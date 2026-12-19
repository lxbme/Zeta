use std::time::{Duration, Instant};

use reqwest::Client;
use serde_json::{Value, json};
use thiserror::Error;
use zeta_core::{
    LlmConfig, LlmProfile, LlmProviderKind, LlmStrategy, LlmTrigger, SemanticVerifyTrigger,
};

use crate::privacy::{PrivacyDecision, PrivacyGuard};
use crate::prompt::{
    RERANK_SYSTEM_PROMPT, REWRITE_SYSTEM_PROMPT, SEMANTIC_VERIFY_SYSTEM_PROMPT,
    build_rerank_prompt, build_rewrite_prompt, build_semantic_verify_prompt, parse_rerank_response,
    parse_rewrite_response, parse_semantic_verify_response, select_rerank_options,
    sentence_system_prompt,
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
    pub model: String,
    pub is_cloud: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub latency_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SemanticVerifyOutcome {
    pub revision: u64,
    pub fix: Option<(u64, String)>,
    pub provider_profile: String,
    pub model: String,
    pub is_cloud: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub latency_ms: u64,
}

struct RawCallReply {
    text: String,
    prompt_tokens: u64,
    completion_tokens: u64,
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

    pub fn is_semantic_verifier_enabled(&self) -> bool {
        let sv = &self.config.semantic_verifier;
        sv.enabled && sv.profile != "disabled" && self.config.profiles.contains_key(&sv.profile)
    }

    pub fn is_profile_cloud(&self, profile_name: &str) -> bool {
        self.config
            .profiles
            .get(profile_name)
            .is_some_and(|p| !p.is_local && !crate::privacy::is_loopback_url(&p.base_url))
    }

    /// Lightweight connectivity & credential check for `zeta-cli doctor` and GUI health panel.
    pub async fn probe_profile(&self, profile_name: &str) -> Result<String, LlmError> {
        let profile = self
            .config
            .profiles
            .get(profile_name)
            .ok_or_else(|| LlmError::ProfileNotFound(profile_name.to_string()))?;
        let key = resolve_api_key(profile)?;
        let base = profile.base_url.trim_end_matches('/');
        let url = match profile.kind {
            LlmProviderKind::Ollama => format!("{base}/api/tags"),
            LlmProviderKind::LocalLlamaCpp | LlmProviderKind::OpenAiCompat => {
                if base.ends_with("/chat/completions") {
                    base.trim_end_matches("/chat/completions").to_string() + "/models"
                } else {
                    format!("{base}/models")
                }
            }
        };
        let probe_timeout = Duration::from_millis(profile.timeout_ms.clamp(4_000, 12_000));
        let mut req = self.http.get(&url).timeout(probe_timeout);
        if let Some(ref k) = key {
            req = req.bearer_auth(k);
        }
        let start = Instant::now();
        let resp = req.send().await?;
        let status = resp.status();
        let ms = start.elapsed().as_millis();
        if status.is_success() {
            return Ok(format!("reachable ({ms}ms, model={})", profile.model));
        }
        // Some OpenAI-compatible gateways disable GET /models (404/405); fall back to a tiny chat probe.
        if matches!(
            profile.kind,
            LlmProviderKind::OpenAiCompat | LlmProviderKind::LocalLlamaCpp
        ) && matches!(status.as_u16(), 404 | 405)
        {
            let chat_url = if base.ends_with("/chat/completions") {
                base.to_string()
            } else {
                format!("{base}/chat/completions")
            };
            let body = json!({
                "model": profile.model,
                "messages": [{ "role": "user", "content": "ping" }],
                "max_tokens": 1,
                "temperature": 0.0,
                "stream": false
            });
            let mut chat_req = self.http.post(&chat_url).timeout(probe_timeout).json(&body);
            if let Some(ref k) = key {
                chat_req = chat_req.bearer_auth(k);
            }
            let chat_start = Instant::now();
            let chat_resp = chat_req.send().await?;
            let chat_status = chat_resp.status();
            let chat_ms = chat_start.elapsed().as_millis();
            if chat_status.is_success() {
                return Ok(format!("reachable ({chat_ms}ms, model={})", profile.model));
            }
            return Err(LlmError::BadResponse(format!(
                "HTTP {chat_status} from {chat_url} ({chat_ms}ms)"
            )));
        }
        Err(LlmError::BadResponse(format!(
            "HTTP {status} from {url} ({ms}ms)"
        )))
    }

    pub async fn verify_semantic(
        &self,
        trigger: &SemanticVerifyTrigger,
    ) -> Result<SemanticVerifyOutcome, LlmError> {
        let sv = &self.config.semantic_verifier;
        if !sv.enabled || sv.profile == "disabled" {
            return Err(LlmError::Disabled);
        }
        let profile_name = &sv.profile;
        let profile = self
            .config
            .profiles
            .get(profile_name)
            .ok_or_else(|| LlmError::ProfileNotFound(profile_name.clone()))?;

        // Enforce privacy guardrails before sending sliding-window context off-box
        let joined_raw: String = trigger
            .editable_tokens
            .iter()
            .map(|t| t.raw_input.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if let PrivacyDecision::Deny(reason) = self.privacy.check(
            profile,
            &trigger.app_class,
            &trigger.window_text,
            &joined_raw,
        ) {
            tracing::warn!(profile = %profile_name, reason = %reason, "semantic verifier blocked by privacy guardrail");
            return Err(LlmError::PrivacyBlocked(reason));
        }

        let user_prompt = build_semantic_verify_prompt(trigger);
        let is_cloud = !profile.is_local && !crate::privacy::is_loopback_url(&profile.base_url);
        let start = Instant::now();
        let reply = match profile.kind {
            LlmProviderKind::LocalLlamaCpp => {
                self.call_openai_compat(profile, SEMANTIC_VERIFY_SYSTEM_PROMPT, &user_prompt, 32, true)
                    .await?
            }
            LlmProviderKind::OpenAiCompat => {
                self.call_openai_compat(profile, SEMANTIC_VERIFY_SYSTEM_PROMPT, &user_prompt, 32, false)
                    .await?
            }
            LlmProviderKind::Ollama => {
                self.call_ollama(profile, SEMANTIC_VERIFY_SYSTEM_PROMPT, &user_prompt, 32, 0)
                    .await?
            }
        };
        let latency_ms = start.elapsed().as_millis() as u64;
        let fix = parse_semantic_verify_response(&reply.text, trigger);

        Ok(SemanticVerifyOutcome {
            revision: trigger.revision,
            fix,
            provider_profile: profile_name.clone(),
            model: profile.model.clone(),
            is_cloud,
            prompt_tokens: reply.prompt_tokens,
            completion_tokens: reply.completion_tokens,
            latency_ms,
        })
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
            return Err(LlmError::BadResponse("fewer than 2 rerank options".into()));
        }

        let sentence = zeta_core::hybrid::sentence_options(&trigger.candidates);
        let (system_prompt, user_prompt, max_tokens) = match strategy {
            LlmStrategy::Rerank => (
                if sentence {
                    sentence_system_prompt(&rerank_options)
                } else {
                    RERANK_SYSTEM_PROMPT
                },
                build_rerank_prompt(trigger, &rerank_options),
                if sentence { 8u32 } else { 4u32 },
            ),
            LlmStrategy::Rewrite => (REWRITE_SYSTEM_PROMPT, build_rewrite_prompt(trigger), 32u32),
        };

        let is_cloud = !profile.is_local && !crate::privacy::is_loopback_url(&profile.base_url);
        let start = Instant::now();
        let reply = match profile.kind {
            LlmProviderKind::LocalLlamaCpp => {
                self.call_openai_compat(profile, system_prompt, &user_prompt, max_tokens, true)
                    .await?
            }
            LlmProviderKind::OpenAiCompat => {
                self.call_openai_compat(profile, system_prompt, &user_prompt, max_tokens, false)
                    .await?
            }
            LlmProviderKind::Ollama => {
                self.call_ollama(
                    profile,
                    system_prompt,
                    &user_prompt,
                    max_tokens,
                    rerank_options.len(),
                )
                .await?
            }
        };
        let latency_ms = start.elapsed().as_millis() as u64;

        let parsed = match strategy {
            LlmStrategy::Rerank => parse_rerank_response(&reply.text, &rerank_options),
            LlmStrategy::Rewrite => parse_rewrite_response(&reply.text),
        }
        .ok_or_else(|| LlmError::BadResponse(format!("unparseable reply: {:?}", reply.text)))?;

        Ok(LlmOutcome {
            revision: trigger.revision,
            text: parsed,
            strategy,
            provider_profile: profile_name.to_string(),
            model: profile.model.clone(),
            is_cloud,
            prompt_tokens: reply.prompt_tokens,
            completion_tokens: reply.completion_tokens,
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
    ) -> Result<RawCallReply, LlmError> {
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
        if base.contains("openrouter.ai")
            && (profile.model.contains("gemini-2.5")
                || profile.model.contains("gemini-3")
                || profile.model.contains("deepseek"))
        {
            body["reasoning"] = json!({ "effort": "none" });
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
            .ok_or_else(|| LlmError::BadResponse(payload.to_string()))?
            .to_string();
        let prompt_tokens = payload["usage"]["prompt_tokens"]
            .as_u64()
            .unwrap_or_else(|| ((system_prompt.len() + user_prompt.len()) as u64 / 3).max(1));
        let completion_tokens = payload["usage"]["completion_tokens"]
            .as_u64()
            .unwrap_or_else(|| (text.len() as u64 / 3).max(1));
        Ok(RawCallReply {
            text,
            prompt_tokens,
            completion_tokens,
        })
    }

    async fn call_ollama(
        &self,
        profile: &LlmProfile,
        system_prompt: &str,
        user_prompt: &str,
        max_tokens: u32,
        option_count: usize,
    ) -> Result<RawCallReply, LlmError> {
        let base = profile.base_url.trim_end_matches('/');
        let url = format!("{base}/api/chat");

        let mut body = json!({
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

        if option_count > 0 {
            // Constrain the local decoder so a small model cannot spend the
            // entire output budget echoing the prompt instead of an index.
            body["format"] =
                json!({"type":"integer","enum":(1..=option_count).collect::<Vec<_>>()});
        }
        let timeout = Duration::from_millis(profile.timeout_ms.max(self.config.timeout_ms));
        let mut req = self.http.post(&url).timeout(timeout).json(&body);
        if let Some(key) = resolve_api_key(profile)? {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await?.error_for_status()?;
        let payload: Value = resp.json().await?;
        let text = payload["message"]["content"]
            .as_str()
            .ok_or_else(|| LlmError::BadResponse(payload.to_string()))?
            .to_string();
        let prompt_tokens = payload["prompt_eval_count"]
            .as_u64()
            .unwrap_or_else(|| ((system_prompt.len() + user_prompt.len()) as u64 / 3).max(1));
        let completion_tokens = payload["eval_count"]
            .as_u64()
            .unwrap_or_else(|| (text.len() as u64 / 3).max(1));
        Ok(RawCallReply {
            text,
            prompt_tokens,
            completion_tokens,
        })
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
