//! Anonymous binary reads for the host's fixed GitHub repository.
//! This method is deliberately absent from the plugin HTTP capability.
use super::HttpBus;
use ark_common::{ArkError, ArkErrorCode, Result};
use std::time::Duration;
use url::Url;

fn unavailable() -> ArkError {
    ArkError::new(
        ArkErrorCode::RuntimeUnavailable,
        "plugin repository unavailable",
    )
    .with_detail("plugin_center_offline")
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("api.github.com" | "raw.githubusercontent.com")
        )
}

impl HttpBus {
    /// GET a fixed-host HTTPS URL (&str) with a byte cap (usize).
    /// Returns Result<Vec<u8>> without redirects, authentication or text decoding.
    pub async fn repository_bytes(&self, raw: &str, limit: usize) -> Result<Vec<u8>> {
        let url = Url::parse(raw).map_err(|_| unavailable())?;
        if !allowed(&url)
            || !self.acquire_quota("ark.builtin.catalog", url.host_str().unwrap_or(""))
        {
            return Err(unavailable());
        }
        let timeout = Duration::from_millis(self.policy.max_timeout_ms.min(25_000));
        let limit = limit.min(16 * 1024 * 1024);
        let fetch = async {
            let mut response = self
                .executor
                .repository_get(url)
                .await
                .map_err(|_| unavailable())?;
            if response.status() != 200
                || response.content_length().is_some_and(|n| n > limit as u64)
            {
                return Err(unavailable());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
                if chunk.len() > limit - bytes.len() {
                    return Err(unavailable());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        };
        tokio::time::timeout(timeout, fetch)
            .await
            .map_err(|_| unavailable())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_transport_never_accepts_off_origin_urls() {
        for value in [
            "http://api.github.com/",
            "https://api.github.com:8443/",
            "https://api.github.com.example.org/",
            "https://root@api.github.com/",
            "https://localhost/",
            "https://raw.githubusercontent.com@127.0.0.1/",
        ] {
            assert!(!allowed(&Url::parse(value).unwrap()));
        }
        assert!(allowed(
            &Url::parse("https://api.github.com/repos/").unwrap()
        ));
    }
}
