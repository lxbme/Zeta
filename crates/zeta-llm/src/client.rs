use std::time::{Duration, Instant};

use reqwest::Client;
use serde_json::{Value, json};
use thiserror::Error;
use zeta_core::{LlmConfig, LlmProfile, LlmProviderKind, LlmStrategy, LlmTrigger};

use crate::privacy::{PrivacyDecision, PrivacyGuard};
use crate::prompt::{
    RERANK_SYSTEM_PROMPT, REWRITE_SYSTEM_PROMPT, build_rerank_prompt, build_rewrite_prompt,
    parse_rerank_response, parse_rewrite_response, select_rerank_options,
};

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("LLM is disabled")]
    Disabled,
    #[error("LLM profile '{0}' not found")]
    ProfileNotFound(String),
    #[error("privacy guardrail blocked request: {0}")]
    PrivacyBlocked(String),
    #[error("missing API key in env '{0}'")]
    MissingApiKey(String),
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("invalid response from provider: {0}")]
    BadResponse(String),
}

#[derive(Debug, Clone)]
pub struct LlmOutcome {
    pub revision: u64,
    pub text: String,
    pub strategy: LlmStrategy,
    pub provider_profile: String,
    pub latency_ms: u64,
}

pub struct LlmClient {
    http: Client,
    config: LlmConfig,
    privacy: PrivacyGuard,
}

impl LlmClient {
    pub fn new(config: LlmConfig) -> Self {
        let http = Client::builder()
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .expect("reqwest client");
        let privacy = PrivacyGuard::new(config.privacy.clone());
        Self {
            http,
            config,
            privacy,
        }
    }

    pub fn config(&self) -> &LlmConfig {
        &self.config
    }

    pub fn is_enabled(&self) -> bool {
        self.config.active_profile != "disabled"
            && self.config.profiles.contains_key(&self.config.active_profile)
    }

    pub async fn infer(
        &self,
        trigger: &LlmTrigger,
        strategy_override: Option<LlmStrategy>,
        profile_override: Option<&str>,
    ) -> Result<LlmOutcome, LlmError> {
        let profile_name = profile_override.unwrap_or(&self.config.active_profile);
        if profile_name == "disabled" {
            return Err(LlmError::Disabled);
        }
        let profile = self
            .config
            .profiles
            .get(profile_name)
            .ok_or_else(|| LlmError::ProfileNotFound(profile_name.to_string()))?;

        // Enforce privacy guardrails before sending anything off-box
        if let PrivacyDecision::Deny(reason) = self.privacy.check(
            profile,
            &trigger.app_class,
            &trigger.prefix_context,
            &trigger.raw_input,
        ) {
            tracing::warn!(profile = profile_name, reason = %reason, "L2 request blocked by privacy guardrail");
            return Err(LlmError::PrivacyBlocked(reason));
        }

        let strategy = strategy_override.unwrap_or(self.config.strategy);
        let rerank_options = if strategy == LlmStrategy::Rerank {
            select_rerank_options(&trigger.candidates)
        } else {
            Vec::new()
        };
        if strategy == LlmStrategy::Rerank && rerank_options.len() < 2 {
            return Err(LlmError::BadResponse(
                "fewer than 2 distinct-language rerank options".into(),
            ));
        }

        let (system_prompt, user_prompt, max_tokens) = match strategy {
            LlmStrategy::Rerank => (
                RERANK_SYSTEM_PROMPT,
                build_rerank_prompt(trigger, &rerank_options),
                4u32,
            ),
            LlmStrategy::Rewrite => (REWRITE_SYSTEM_PROMPT, build_rewrite_prompt(trigger), 32u32),
        };

        let start = Instant::now();
        let raw_reply = match profile.kind {
            LlmProviderKind::LocalLlamaCpp => {
                self.call_openai_compat(profile, system_prompt, &user_prompt, max_tokens, true)
                    .await?
            }
            LlmProviderKind::OpenAiCompat => {
                self.call_openai_compat(profile, system_prompt, &user_prompt, max_tokens, false)
                    .await?
            }
            LlmProviderKind::Ollama => {
                self.call_ollama(profile, system_prompt, &user_prompt, max_tokens)
                    .await?
            }
        };
        let latency_ms = start.elapsed().as_millis() as u64;

        let parsed = match strategy {
            LlmStrategy::Rerank => parse_rerank_response(&raw_reply, &rerank_options),
            LlmStrategy::Rewrite => parse_rewrite_response(&raw_reply),
        }
        .ok_or_else(|| LlmError::BadResponse(format!("unparseable reply: {raw_reply:?}")))?;

        Ok(LlmOutcome {
            revision: trigger.revision,
            text: parsed,
            strategy,
            provider_profile: profile_name.to_string(),
            latency_ms,
        })
    }

    async fn call_openai_compat(
        &self,
        profile: &LlmProfile,
        system_prompt: &str,
        user_prompt: &str,
        max_tokens: u32,
        cache_prompt: bool,
    ) -> Result<String, LlmError> {
        let base = profile.base_url.trim_end_matches('/');
        let url = if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        };

        let mut body = json!({
            "model": profile.model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "temperature": 0.0,
            "max_tokens": max_tokens,
            "stream": false
        });
        if cache_prompt {
            // llama-server KV cache prefix reuse
            body["cache_prompt"] = json!(true);
        }

        let timeout = Duration::from_millis(profile.timeout_ms.max(self.config.timeout_ms));
        let mut req = self.http.post(&url).timeout(timeout).json(&body);

        if let Some(key) = resolve_api_key(profile)? {
            req = req.bearer_auth(key);
        }
        if base.contains("openrouter.ai") {
            req = req
                .header("HTTP-Referer", "https://github.com/zeta-ime/zeta")
                .header("X-Title", "Zeta IME");
        }

        let resp = req.send().await?.error_for_status()?;
        let payload: Value = resp.json().await?;
        let text = payload["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| LlmError::BadResponse(payload.to_string()))?;
        Ok(text.to_string())
    }

    async fn call_ollama(
        &self,
        profile: &LlmProfile,
        system_prompt: &str,
        user_prompt: &str,
        max_tokens: u32,
    ) -> Result<String, LlmError> {
        let base = profile.base_url.trim_end_matches('/');
        let url = format!("{base}/api/chat");

        let body = json!({
            "model": profile.model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "stream": false,
            "think": false,
            "options": {
                "temperature": 0.0,
                "num_predict": max_tokens
            }
        });

        let timeout = Duration::from_millis(profile.timeout_ms.max(self.config.timeout_ms));
        let mut req = self.http.post(&url).timeout(timeout).json(&body);
        if let Some(key) = resolve_api_key(profile)? {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await?.error_for_status()?;
        let payload: Value = resp.json().await?;
        let text = payload["message"]["content"]
            .as_str()
            .ok_or_else(|| LlmError::BadResponse(payload.to_string()))?;
        Ok(text.to_string())
    }
}

fn resolve_api_key(profile: &LlmProfile) -> Result<Option<String>, LlmError> {
    if let Some(ref key) = profile.api_key {
        if !key.is_empty() {
            return Ok(Some(key.clone()));
        }
    }
    if let Some(ref env_name) = profile.api_key_env {
        match std::env::var(env_name) {
            Ok(v) if !v.is_empty() => return Ok(Some(v)),
            _ => return Err(LlmError::MissingApiKey(env_name.clone())),
        }
    }
    Ok(None)
}
