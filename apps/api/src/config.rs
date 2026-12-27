use anyhow::{bail, Context};
use std::fmt;

const DEFAULT_API_ADDR: &str = "127.0.0.1:8080";
const DEFAULT_CORS_ORIGIN: &str = "http://localhost:3000";
const DEFAULT_AGENT_URL: &str = "http://localhost:8081";
const DEFAULT_LLM_MODEL: &str = "gemini-2.5-flash";

pub struct ApiConfig {
    pub database_url: String,
    pub session_secret: String,
    pub livekit_url: String,
    pub livekit_api_key: String,
    pub livekit_api_secret: String,
    pub api_addr: String,
    pub cors_origin: String,
    pub cookie_secure: bool,
    pub agent_url: String,
    pub internal_api_key: Option<String>,
    pub llm_api_key: Option<String>,
    pub llm_model: String,
}

impl fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiConfig")
            .field("database_url", &"[REDACTED]")
            .field("session_secret", &"[REDACTED]")
            .field("livekit_url", &self.livekit_url)
            .field("livekit_api_key", &"[REDACTED]")
            .field("livekit_api_secret", &"[REDACTED]")
            .field("api_addr", &self.api_addr)
            .field("cors_origin", &self.cors_origin)
            .field("cookie_secure", &self.cookie_secure)
            .field("agent_url", &self.agent_url)
            .field(
                "internal_api_key",
                &self.internal_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "llm_api_key",
                &self.llm_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("llm_model", &self.llm_model)
            .finish()
    }
}

impl ApiConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let _ = dotenvy::dotenv();
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> anyhow::Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let database_url = required_var(&lookup, "DATABASE_URL")?;
        let session_secret = required_var(&lookup, "SESSION_SECRET")?;
        if session_secret.len() < 16 {
            bail!("SESSION_SECRET must be at least 16 characters");
        }
        let livekit_url = required_var(&lookup, "LIVEKIT_URL")?;
        let livekit_api_key = required_var(&lookup, "LIVEKIT_API_KEY")?;
        let livekit_api_secret = required_var(&lookup, "LIVEKIT_API_SECRET")?;
        let api_addr = optional_var(&lookup, "API_ADDR", DEFAULT_API_ADDR);
        let cors_origin = optional_var(&lookup, "CORS_ORIGIN", DEFAULT_CORS_ORIGIN);
        let cookie_secure = lookup("COOKIE_SECURE")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let agent_url = optional_var(&lookup, "AGENT_URL", DEFAULT_AGENT_URL)
            .trim_end_matches('/')
            .to_string();
        let internal_api_key = optional_secret(&lookup, "INTERNAL_API_KEY");
        let llm_api_key = optional_secret(&lookup, "LLM_API_KEY");
        let llm_model = optional_var(&lookup, "LLM_MODEL", DEFAULT_LLM_MODEL);

        Ok(Self {
            database_url,
            session_secret,
            livekit_url,
            livekit_api_key,
            livekit_api_secret,
            api_addr,
            cors_origin,
            cookie_secure,
            agent_url,
            internal_api_key,
            llm_api_key,
            llm_model,
        })
    }
}

fn required_var<F>(lookup: &F, name: &str) -> anyhow::Result<String>
where
    F: Fn(&str) -> Option<String>,
{
    let val =
        lookup(name).with_context(|| format!("missing required environment variable {name}"))?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        bail!("environment variable {name} must not be empty");
    }
    Ok(trimmed.to_string())
}

fn optional_var<F>(lookup: &F, name: &str, default: &str) -> String
where
    F: Fn(&str) -> Option<String>,
{
    lookup(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn optional_secret<F>(lookup: &F, name: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    lookup(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::ApiConfig;
    use std::collections::HashMap;

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn loads_defaults_and_redacts_secrets() {
        let cfg = ApiConfig::from_lookup(map_lookup(&[
            ("DATABASE_URL", "postgres://user:pass@host/db"),
            ("SESSION_SECRET", "super-secret-session-value-123"),
            ("LIVEKIT_URL", "wss://example.livekit.cloud"),
            ("LIVEKIT_API_KEY", "lk-key-secret"),
            ("LIVEKIT_API_SECRET", "lk-api-secret"),
            ("INTERNAL_API_KEY", "internal-secret-xyz"),
            ("LLM_API_KEY", "gemini-secret-abc"),
        ]))
        .expect("valid config");

        assert_eq!(cfg.api_addr, "127.0.0.1:8080");
        assert_eq!(cfg.cors_origin, "http://localhost:3000");
        assert!(!cfg.cookie_secure);
        assert_eq!(cfg.agent_url, "http://localhost:8081");
        assert_eq!(cfg.llm_model, "gemini-2.5-flash");
        assert_eq!(cfg.internal_api_key.as_deref(), Some("internal-secret-xyz"));
        assert_eq!(cfg.llm_api_key.as_deref(), Some("gemini-secret-abc"));

        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("pass"));
        assert!(!rendered.contains("super-secret-session-value-123"));
        assert!(!rendered.contains("lk-key-secret"));
        assert!(!rendered.contains("lk-api-secret"));
        assert!(!rendered.contains("internal-secret-xyz"));
        assert!(!rendered.contains("gemini-secret-abc"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn trims_agent_url_trailing_slash_and_treats_blank_optional_secrets_as_none() {
        let cfg = ApiConfig::from_lookup(map_lookup(&[
            ("DATABASE_URL", "postgres://user:pass@host/db"),
            ("SESSION_SECRET", "super-secret-session-value-123"),
            ("LIVEKIT_URL", "wss://example.livekit.cloud"),
            ("LIVEKIT_API_KEY", "lk-key"),
            ("LIVEKIT_API_SECRET", "lk-secret"),
            ("AGENT_URL", "http://127.0.0.1:9090/"),
            ("INTERNAL_API_KEY", "   "),
            ("LLM_API_KEY", ""),
            ("LLM_MODEL", "gemini-2.5-pro"),
        ]))
        .expect("valid config");

        assert_eq!(cfg.agent_url, "http://127.0.0.1:9090");
        assert_eq!(cfg.internal_api_key, None);
        assert_eq!(cfg.llm_api_key, None);
        assert_eq!(cfg.llm_model, "gemini-2.5-pro");
    }

    #[test]
    fn rejects_short_session_secret() {
        let err = ApiConfig::from_lookup(map_lookup(&[
            ("DATABASE_URL", "postgres://user:pass@host/db"),
            ("SESSION_SECRET", "too-short"),
            ("LIVEKIT_URL", "wss://example.livekit.cloud"),
            ("LIVEKIT_API_KEY", "lk-key"),
            ("LIVEKIT_API_SECRET", "lk-secret"),
        ]));
        assert!(err.is_err());
    }
}
