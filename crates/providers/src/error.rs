use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProviderError {
    #[error("provider timeout: {0}")]
    Timeout(String),
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    #[error("provider rate limited: {0}")]
    RateLimited(String),
    #[error("provider invalid response: {0}")]
    InvalidResponse(String),
}

#[cfg(test)]
mod tests {
    use super::ProviderError;

    #[test]
    fn display_formats_all_variants() {
        assert_eq!(
            ProviderError::Timeout("5s elapsed".to_string()).to_string(),
            "provider timeout: 5s elapsed"
        );
        assert_eq!(
            ProviderError::Unavailable("socket closed".to_string()).to_string(),
            "provider unavailable: socket closed"
        );
        assert_eq!(
            ProviderError::RateLimited("429".to_string()).to_string(),
            "provider rate limited: 429"
        );
        assert_eq!(
            ProviderError::InvalidResponse("bad json".to_string()).to_string(),
            "provider invalid response: bad json"
        );
    }
}
