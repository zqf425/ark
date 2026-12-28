use super::store_tests::entry;
use crate::service::store::ProviderStore;
use ark_contract::{ProviderModelCatalogRequest, ProviderTestRequest};

#[tokio::test]
async fn transport_offline_table_keeps_local_settings_but_never_probes_or_lists_remotely() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_path_buf());
    let mut configured = entry("offline", Some("not-for-the-log"));
    configured.base_url = "http://127.0.0.1:1/v1".into();
    store.upsert(configured, true).unwrap();
    assert_eq!(store.list().providers.len(), 1);
    let error = store
        .models(ProviderModelCatalogRequest {
            provider_id: Some("offline".into()),
            connection: None,
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::RuntimeUnavailable);
    assert!(!error.message.contains("not-for-the-log"));
    let probe = store
        .test(ProviderTestRequest {
            provider_id: Some("offline".into()),
            entry: None,
        })
        .await;
    assert!(!probe.ok);
    assert_eq!(probe.status, None);
    assert!(probe.message.contains("transport"));
    assert!(!probe.message.contains("not-for-the-log"));
}

#[tokio::test]
async fn transport_probe_uses_the_injected_catalog_pool() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    server.set_nonblocking(true).unwrap();
    let listener = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Ok((mut socket, _)) = server.accept() {
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut request = [0_u8; 4096];
                let count = socket.read(&mut request).unwrap();
                socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                return String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "probe did not reach the local test server"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .user_agent("injected-catalog-policy")
        .build()
        .unwrap();
    let store = ProviderStore::with_catalog_client(
        dir.path().to_owned(),
        ark_llm::ModelCatalogClient::new(client),
    );
    let mut draft = entry("probe", Some("test-key"));
    draft.base_url = format!("http://{address}/v1");
    let reply = store
        .test(ProviderTestRequest {
            provider_id: None,
            entry: Some(draft),
        })
        .await;
    assert_eq!(reply.status, Some(401));
    let headers = listener.join().unwrap();
    assert!(
        headers.contains("user-agent: injected-catalog-policy"),
        "probe bypassed the injected transport"
    );
}
