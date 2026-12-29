//! A separate, non-credentialled host operation for discovered sources.
//! No changes to the manifest allowlist, no raw URL in logs or client errors.
use super::{Executor, HttpBus};
use ark_common::{is_public_ip, ArkError, Result};
use std::time::Duration;
use url::Url;

impl HttpBus {
    /// Fetch public text for a validated app (plugin id and URL as &str).
    /// Returns Result<ark_ports::PublicSource>, bounded across DNS resolution and all hops.
    pub async fn read_public_source(
        &self,
        plugin_id: &str,
        raw: &str,
    ) -> Result<ark_ports::PublicSource> {
        self.grant(plugin_id)?;
        let timeout = self
            .policy
            .max_timeout_ms
            .min(self.policy.default_timeout_ms)
            .min(15_000);
        let result = tokio::time::timeout(
            Duration::from_millis(timeout),
            self.read_source_hops(plugin_id, raw, timeout),
        )
        .await
        .map_err(|_| ArkError::validation("source read timed out"))?;
        if result.is_err() {
            self.record_denial(
                plugin_id,
                "GET",
                "<public-source>",
                crate::HttpDenialReason::HostNotAllowed,
                "public source unavailable",
            );
        }
        result
    }

    async fn read_source_hops(
        &self,
        owner: &str,
        raw: &str,
        timeout: u64,
    ) -> Result<ark_ports::PublicSource> {
        let mut url = Url::parse(raw).map_err(|_| invalid())?;
        for _ in 0..=self.policy.max_redirects.min(4) {
            let host = validate(&url)?;
            if !self.acquire_quota(owner, host) {
                return Err(ArkError::validation("public source rate limit reached"));
            }
            let addresses = tokio::net::lookup_host((host, 443))
                .await
                .map_err(|_| invalid())?
                .collect::<Vec<_>>();
            if addresses.is_empty() || addresses.iter().any(|addr| !is_public_ip(addr.ip())) {
                return Err(invalid());
            }
            let executor = Executor::pinned(self.policy.clone(), host, &addresses)?;
            let reply = executor
                .send("GET", &url, &Default::default(), None, timeout)
                .await
                .map_err(|_| ArkError::validation("source unavailable or too large"))?;
            match reply.status {
                200 if reply.body.len() <= 2 * 1024 * 1024 && !reply.body.contains('\0') => {
                    return Ok(ark_ports::PublicSource {
                        final_url: url.into(),
                        content: reply.body,
                    });
                }
                301 | 302 | 303 | 307 | 308 if self.policy.follow_redirects => {
                    let location = reply.headers.get("location").ok_or_else(invalid)?;
                    url = url.join(location).map_err(|_| invalid())?;
                }
                _ => return Err(ArkError::validation("invalid public source response")),
            }
        }
        Err(ArkError::validation("too many redirects"))
    }
}

fn invalid() -> ArkError {
    ArkError::validation("expected public HTTPS source")
}

fn validate(url: &Url) -> Result<&str> {
    let host = url.host_str().ok_or_else(invalid)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
        || url.as_str().len() > 4096
        || !host.contains('.')
        || host.ends_with('.')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || matches!(url.host(), Some(url::Host::Ipv6(_)))
    {
        return Err(invalid());
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn public_reads_are_pinned_and_never_expand_normal_grants() {
        let bus = HttpBus::builder(Arc::new(crate::InMemoryDiagnosticSink::default()))
            .build()
            .unwrap();
        bus.register_plugin("test.app", "1.0.0", &[]).unwrap();
        for raw in [
            "http://example.org/",
            "https://localhost/",
            "https://127.1/",
            "https://169.254.169.254/",
            "https://[::1]/",
            "https://a:b@test.org/",
            "https://example.org:8888",
            "file:///config",
        ] {
            assert!(
                bus.read_public_source("test.app", raw).await.is_err(),
                "{raw}"
            );
        }
        assert!(bus
            .read_public_source("unknown.app", "https://example.org")
            .await
            .is_err());
    }
}
