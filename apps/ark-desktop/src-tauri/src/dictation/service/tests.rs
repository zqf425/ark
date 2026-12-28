use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn multipart_service(base: &str, model: &str, key: &str) -> Service {
    Service::decode(&serde_json::json!({"base_url":base,"model":model,"api_key":key}).to_string())
        .unwrap()
}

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
        let service = multipart_service(&url, "asr-test", key);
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
        let service = multipart_service(&url, "asr", "");
        let signal = AtomicU8::new(super::super::STOP);
        let output = tauri::async_runtime::block_on(transcribe(&service, vec![0; 64], &signal));
        assert_eq!(output, Err(error));
        handle.join().unwrap();
    }
}

#[test]
fn cancelled_capture_never_connects_to_service() {
    let service = multipart_service("http://127.0.0.1:1/v1", "asr", "");
    let signal = AtomicU8::new(CANCEL);
    let result = tauri::async_runtime::block_on(transcribe(&service, vec![0; 64], &signal));
    assert_eq!(result, Err("cancelled"));
}

fn chat_exchange(
    protocol: &str,
    headers: serde_json::Value,
    code: u16,
    body: &'static str,
) -> (Transcript, String) {
    let (url, handle) = local_server(code, body);
    let doc = serde_json::json!({
        "base_url":format!("{url}/proxy/v1/chat/completions"),
        "model":"synthetic-asr","api_key":"provider-credential",
        "protocol":protocol,"headers":headers,
    });
    let service = Service::decode(&doc.to_string()).unwrap();
    let signal = AtomicU8::new(super::super::LISTEN);
    let output =
        tauri::async_runtime::block_on(transcribe(&service, b"RIFFsample".to_vec(), &signal));
    (output, String::from_utf8(handle.join().unwrap()).unwrap())
}

#[test]
fn explicit_multipart_keeps_its_payload_and_honours_a_custom_credential() {
    let (url, handle) = local_server(200, r#"{"text":"听写完成"}"#);
    let doc = serde_json::json!({
        "base_url":url,"model":"dictation","api_key":"unused",
        "protocol":"audio_transcriptions", "headers":{"API-Key":"custom-key"}
    });
    let service = Service::decode(&doc.to_string()).unwrap();
    let signal = AtomicU8::new(super::super::STOP);
    let result =
        tauri::async_runtime::block_on(transcribe(&service, b"RIFFtest".to_vec(), &signal));
    assert_eq!(result.as_deref(), Ok("听写完成"));
    let request = String::from_utf8(handle.join().unwrap()).unwrap();
    assert!(request.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
    assert!(request.contains("multipart/form-data") && request.contains("RIFFtest"));
    assert!(request.contains("api-key: custom-key"));
    assert!(!request.contains("authorization:") && !request.contains("unused"));
}

const CHAT_REPLY: &str = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"{\"transcript\":\"  请检查一下代码。  \"}","reasoning_content":"private","tool_calls":[]}}]}"#;

#[test]
fn chat_audio_url_posts_the_wav_inline_with_only_the_configured_auth_header() {
    for name in ["Api-Key", "X-API-KEY"] {
        let (result, raw) = chat_exchange(
            "chat_audio_url",
            serde_json::json!({(name):"custom-key"}),
            200,
            CHAT_REPLY,
        );
        assert_eq!(result.as_deref(), Ok("请检查一下代码。"));
        let (head, data) = raw.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /proxy/v1/chat/completions HTTP/1.1"));
        assert!(head.contains(&format!("{}: custom-key", name.to_ascii_lowercase())));
        assert!(!head.contains("authorization:"));
        assert!(!raw.contains("provider-credential"));
        assert!(!raw.contains("cookie:"));
        assert_eq!(head.matches("content-type: application/json").count(), 1);
        let body: serde_json::Value = serde_json::from_str(data).unwrap();
        assert_eq!(body["model"], "synthetic-asr");
        assert_eq!(body["stream"], false);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
        let input = &body["messages"][1]["content"];
        assert_eq!(
            input[0],
            serde_json::json!({
                "type":"audio_url","audio_url":{"url":"data:audio/wav;base64,UklGRnNhbXBsZQ=="}
            })
        );
        assert_eq!(input[1]["type"], "text");
        assert!(input[1]["text"].as_str().unwrap().contains("transcript"));
        assert_eq!(body["temperature"], 0);
        assert!(!data.contains("custom-key"));
        assert!(body.get("tools").is_none());
    }
}

#[test]
fn chat_input_audio_uses_wav_format_raw_base64_and_bearer() {
    let (result, raw) = chat_exchange("chat_input_audio", serde_json::json!({}), 200, CHAT_REPLY);
    assert_eq!(result.as_deref(), Ok("请检查一下代码。"));
    let (head, data) = raw.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("authorization: Bearer provider-credential"));
    assert!(!head.contains("api-key:"));
    let body: serde_json::Value = serde_json::from_str(data).unwrap();
    assert!(body.get("chat_template_kwargs").is_none());
    assert_eq!(
        body["messages"][1]["content"][0],
        serde_json::json!({
            "type":"input_audio","input_audio":{"data":"UklGRnNhbXBsZQ==","format":"wav"}
        })
    );
}

#[test]
fn valid_transcript_never_overrides_an_unsafe_chat_envelope() {
    for (location, field, value) in [
        ("response", "error", serde_json::json!({"code": 400})),
        ("choice", "finish_reason", serde_json::json!("length")),
        ("message", "role", serde_json::json!("tool")),
        ("message", "tool_calls", serde_json::json!([{}])),
        ("message", "function_call", serde_json::json!({})),
        ("message", "refusal", serde_json::json!("blocked")),
    ] {
        let mut body: serde_json::Value = serde_json::from_str(CHAT_REPLY).unwrap();
        let object = match location {
            "response" => &mut body,
            "choice" => &mut body["choices"][0],
            _ => &mut body["choices"][0]["message"],
        };
        object[field] = value;
        assert_eq!(chat_text(&body), None, "{field}");
    }
}

#[test]
fn chat_transcripts_do_not_leak_thoughts_errors_or_partial_output() {
    for bad in [
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"记住了。"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"answer\":\"记住了。\"}"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"transcript\":\"<think>private\"}"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"transcript\":\"words\",\"extra\":1}"}}]}"#,
        r#"{"text":"multipart only"}"#,
        r#"{"choices":[{"message":{"content":"unknown finish"}}]}"#,
        r#"{"choices":[{"finish_reason":"length","message":{"content":"partial"}}]}"#,
        r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"action"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"action","tool_calls":[{}]}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"action","function_call":{}}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"refusal":"blocked","content":"refused"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"reasoning_content":"private"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"<think>private</think>abc"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"hidden</THINK>abc"}}]}"#,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":[{"text":"unsupported"}]}}]}"#,
    ] {
        let (result, _) = chat_exchange("chat_audio_url", serde_json::json!({}), 200, bad);
        assert_eq!(result, Err("service_response"));
    }
    let empty =
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"transcript\":\" \"}"}}]}"#;
    for (code, body, expected) in [
        (200, empty, "no_speech"),
        (307, "redirect", "service_rejected"),
        (401, "private", "service_auth"),
        (429, "busy", "service_unavailable"),
        (504, "timeout", "timeout"),
    ] {
        let (result, _) = chat_exchange("chat_audio_url", serde_json::json!({}), code, body);
        assert_eq!(result, Err(expected));
    }
}
