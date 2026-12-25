use anyhow::{bail, Context};
use std::fmt;

const DEFAULT_SPIKE_ROOM: &str = "spike";
const DEFAULT_LLM_MODEL: &str = "gemini-2.5-flash";

pub struct Config {
    pub livekit_url: String,
    pub livekit_api_key: String,
    pub livekit_api_secret: String,
    pub deepgram_api_key: Option<String>,
    pub llm_api_key: Option<String>,
    pub llm_model: String,
    pub spike_room: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dg_state = if self.deepgram_api_key.is_some() {
            "[REDACTED]"
        } else {
            "<unset>"
        };
        let llm_state = if self.llm_api_key.is_some() {
            "[REDACTED]"
        } else {
            "<unset>"
        };
        f.debug_struct("Config")
            .field("livekit_url", &self.livekit_url)
            .field("livekit_api_key", &"[REDACTED]")
            .field("livekit_api_secret", &"[REDACTED]")
            .field("deepgram_api_key", &dg_state)
            .field("llm_api_key", &llm_state)
            .field("llm_model", &self.llm_model)
            .field("spike_room", &self.spike_room)
            .finish()
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let _ = dotenvy::dotenv();
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup<F>(lookup: F) -> anyhow::Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let livekit_url = required_var(&lookup, "LIVEKIT_URL")?;
        let livekit_api_key = required_var(&lookup, "LIVEKIT_API_KEY")?;
        let livekit_api_secret = required_var(&lookup, "LIVEKIT_API_SECRET")?;
        let deepgram_api_key = lookup("DEEPGRAM_API_KEY")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let llm_api_key = lookup("LLM_API_KEY")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let llm_model = lookup("LLM_MODEL")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_LLM_MODEL.to_string());
        let spike_room = lookup("SPIKE_ROOM")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_SPIKE_ROOM.to_string());

        Ok(Self {
            livekit_url,
            livekit_api_key,
            livekit_api_secret,
            deepgram_api_key,
            llm_api_key,
            llm_model,
            spike_room,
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

#[cfg(test)]
mod tests {
    use super::Config;
    use std::collections::HashMap;

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn loads_valid_config() {
        let cfg = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "testkey"),
            ("LIVEKIT_API_SECRET", "testsecret"),
            ("SPIKE_ROOM", "my-spike"),
        ]))
        .expect("valid config should load");

        assert_eq!(cfg.livekit_url, "ws://localhost:7880");
        assert_eq!(cfg.livekit_api_key, "testkey");
        assert_eq!(cfg.livekit_api_secret, "testsecret");
        assert_eq!(cfg.spike_room, "my-spike");
    }

    #[test]
    fn defaults_spike_room_when_unset_or_blank() {
        let cfg = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "testkey"),
            ("LIVEKIT_API_SECRET", "testsecret"),
            ("SPIKE_ROOM", "   "),
        ]))
        .expect("blank SPIKE_ROOM should default");

        assert_eq!(cfg.spike_room, "spike");
    }

    #[test]
    fn errors_when_required_var_missing_or_empty() {
        let missing = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "testkey"),
        ]));
        assert!(missing.is_err());

        let empty = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "   "),
            ("LIVEKIT_API_SECRET", "testsecret"),
        ]));
        assert!(empty.is_err());
    }

    #[test]
    fn debug_redacts_secrets() {
        let cfg = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "super-secret-key"),
            ("LIVEKIT_API_SECRET", "super-secret-value"),
            ("DEEPGRAM_API_KEY", "super-secret-dg"),
            ("LLM_API_KEY", "super-secret-llm"),
        ]))
        .expect("valid config should load");

        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-key"));
        assert!(!rendered.contains("super-secret-value"));
        assert!(!rendered.contains("super-secret-dg"));
        assert!(!rendered.contains("super-secret-llm"));
        assert!(rendered.contains("[REDACTED]"));
        assert_eq!(cfg.llm_model, "gemini-2.5-flash");
    }

    #[test]
    fn optional_deepgram_key_treats_blank_as_none() {
        let cfg = Config::from_lookup(map_lookup(&[
            ("LIVEKIT_URL", "ws://localhost:7880"),
            ("LIVEKIT_API_KEY", "testkey"),
            ("LIVEKIT_API_SECRET", "testsecret"),
            ("DEEPGRAM_API_KEY", "   "),
        ]))
        .expect("blank DEEPGRAM_API_KEY should be accepted as None");

        assert_eq!(cfg.deepgram_api_key, None);
    }
}
