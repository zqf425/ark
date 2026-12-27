use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn request_bytes(stream: &mut std::net::TcpStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        let size = stream.read(&mut chunk).unwrap();
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..size]);
        if let Some(offset) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..offset]).to_lowercase();
            let len = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0usize);
            if bytes.len() >= offset + 4 + len {
                break;
            }
        }
    }
    bytes
}

fn local_server(code: u16, body: &'static str) -> (String, thread::JoinHandle<Vec<u8>>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let bytes = request_bytes(&mut stream);
        write!(stream, "HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nLocation: /other\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        bytes
    });
    (url, handle)
}

#[test]
fn custom_endpoint_receives_one_wav_with_the_configured_model_and_optional_key() {
    for key in ["", "fixture-key"] {
        let (url, handle) = local_server(200, r#"{"text":"收到语音"}"#);
        let service = Service::new(&url, "asr-test", key).unwrap();
        let signal = AtomicU8::new(super::super::LISTEN);
        let output =
            tauri::async_runtime::block_on(transcribe(&service, b"RIFFsample".to_vec(), &signal));
        assert_eq!(output.as_deref(), Ok("收到语音"));
        let request = String::from_utf8(handle.join().unwrap()).unwrap();
        assert!(request.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(request.contains("multipart/form-data"));
        assert!(request.contains("name=\"model\"\r\n\r\nasr-test"));
        assert!(request.contains("name=\"file\"; filename=\"dictation.wav\""));
        assert!(request.contains("RIFFsample"));
        assert_eq!(
            request.contains("authorization: Bearer fixture-key"),
            !key.is_empty()
        );
        assert_eq!(request.contains("authorization:"), !key.is_empty());
    }
}

#[test]
fn rejects_redirects_relay_errors_and_bad_payloads_without_disclosing_content() {
    for (code, body, error) in [
        (307, "redirect", "service_rejected"),
        (401, "secret", "service_auth"),
        (413, "secret", "service_rejected"),
        (503, "secret", "service_unavailable"),
        (200, "garbled", "service_response"),
        (200, "{}", "service_response"),
        (200, r#"{"text":" "}"#, "no_speech"),
    ] {
        let (url, handle) = local_server(code, body);
        let service = Service::new(&url, "asr", "").unwrap();
        let signal = AtomicU8::new(super::super::STOP);
        let output = tauri::async_runtime::block_on(transcribe(&service, vec![0; 64], &signal));
        assert_eq!(output, Err(error));
        handle.join().unwrap();
    }
}

#[test]
fn cancelled_capture_never_connects_to_service() {
    let service = Service::new("http://127.0.0.1:1/v1", "asr", "").unwrap();
    let signal = AtomicU8::new(CANCEL);
    let result = tauri::async_runtime::block_on(transcribe(&service, vec![0; 64], &signal));
    assert_eq!(result, Err("cancelled"));
}
