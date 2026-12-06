use regex::RegexSet;
use zeta_core::{LlmProfile, PrivacyConfig};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyDecision {
    Allow,
    Deny(String),
}

/// Enforces security & privacy guardrails before any context leaves localhost.
pub struct PrivacyGuard {
    cfg: PrivacyConfig,
    secret_patterns: RegexSet,
}

impl PrivacyGuard {
    pub fn new(cfg: PrivacyConfig) -> Self {
        let secret_patterns = RegexSet::new([
            r"(?i)\bsk-[a-z0-9_-]{12,}\b",
            r"(?i)\bsk-or-v1-[a-z0-9]{12,}\b",
            r"\bgh[pousr]_[A-Za-z0-9_]{16,}\b",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z\-_]{20,}\b",
            r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b",
            r"(?i)\bbearer\s+[a-z0-9._\-]{12,}",
            r"(?i)(password|passwd|api[_-]?key|secret|access[_-]?token)\s*[:=]\s*\S+",
            r"(?i)\bsudo\s+-S\b",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        ])
        .expect("valid secret regexes");

        Self {
            cfg,
            secret_patterns,
        }
    }

    pub fn check(
        &self,
        profile: &LlmProfile,
        app_class: &str,
        prefix_context: &str,
        raw_input: &str,
    ) -> PrivacyDecision {
        // Local loopback inference (local llama.cpp / local Ollama) never leaves the machine
        if profile.is_local || is_loopback_url(&profile.base_url) {
            return PrivacyDecision::Allow;
        }

        // 1. Check app denylist for remote / cloud providers
        let app_lower = app_class.to_ascii_lowercase();
        let is_denied_app = self
            .cfg
            .cloud_deny_apps
            .iter()
            .any(|denied| !denied.is_empty() && app_lower.contains(&denied.to_ascii_lowercase()));

        if is_denied_app {
            let allow_lan =
                self.cfg.allow_lan_for_denied_apps && is_private_lan_url(&profile.base_url);
            if !allow_lan {
                return PrivacyDecision::Deny(format!(
                    "app '{app_class}' is blocked from non-local LLM endpoint '{}'",
                    profile.base_url
                ));
            }
        }

        // 2. Check secret patterns in context or raw input
        if self.cfg.block_secret_patterns {
            if self.secret_patterns.is_match(prefix_context)
                || self.secret_patterns.is_match(raw_input)
            {
                return PrivacyDecision::Deny(
                    "potential credential/secret detected in context; blocked from non-local LLM"
                        .to_string(),
                );
            }
        }

        PrivacyDecision::Allow
    }
}

pub fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
}

pub fn is_private_lan_url(url: &str) -> bool {
    if is_loopback_url(url) {
        return true;
    }
    let stripped = url
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let host = stripped
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host.starts_with("192.168.")
        || host.starts_with("10.")
        || host.ends_with(".local")
        || host.ends_with(".lan")
        || is_172_private(&host)
}

fn is_172_private(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("172.") else {
        return false;
    };
    let second = rest
        .split('.')
        .next()
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);
    (16..=31).contains(&second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::LlmProviderKind;

    fn openrouter_profile() -> LlmProfile {
        LlmProfile {
            kind: LlmProviderKind::OpenAiCompat,
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "qwen/qwen-2.5-7b-instruct".into(),
            api_key: None,
            api_key_env: Some("OPENROUTER_API_KEY".into()),
            is_local: false,
            timeout_ms: 2000,
        }
    }

    fn local_profile() -> LlmProfile {
        LlmProfile {
            kind: LlmProviderKind::LocalLlamaCpp,
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen2.5-0.5b-instruct".into(),
            api_key: None,
            api_key_env: None,
            is_local: true,
            timeout_ms: 250,
        }
    }

    #[test]
    fn blocks_terminal_and_secrets_for_cloud() {
        let guard = PrivacyGuard::new(PrivacyConfig::default());
        let cloud = openrouter_profile();
        assert!(matches!(
            guard.check(&cloud, "kitty", "git status", "dayin"),
            PrivacyDecision::Deny(_)
        ));
        assert!(matches!(
            guard.check(&cloud, "firefox", "export OPENAI_API_KEY=sk-1234567890abcdef", "test"),
            PrivacyDecision::Deny(_)
        ));
        assert_eq!(
            guard.check(&cloud, "firefox", "print(\"aaa\") // ", "dayin"),
            PrivacyDecision::Allow
        );
    }

    #[test]
    fn allows_local_gpu_always() {
        let guard = PrivacyGuard::new(PrivacyConfig::default());
        let local = local_profile();
        assert_eq!(
            guard.check(&local, "kitty", "password=secret", "dayin"),
            PrivacyDecision::Allow
        );
    }
}
