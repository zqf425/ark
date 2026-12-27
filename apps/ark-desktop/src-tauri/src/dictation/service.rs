//! A configured provider receives the finalized in-memory WAV exactly once.
//! Never retry against another model or follow an upload redirect.
use super::{settings::Service, Transcript, CANCEL};
use reqwest::{multipart, Client};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

const MAX_RESPONSE: usize = 256 * 1024;

fn transport_error(error: reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else {
        "service_unavailable"
    }
}

async fn upload(service: &Service, wav: Vec<u8>) -> Transcript {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(transport_error)?;
    let audio = multipart::Part::bytes(wav)
        .file_name("dictation.wav")
        .mime_str("audio/wav")
        .map_err(transport_error)?;
    let form = multipart::Form::new()
        .text("model", service.model.clone())
        .part("file", audio);
    let mut request = client.post(service.endpoint()).multipart(form);
    if !service.key.is_empty() {
        request = request.bearer_auth(&service.key);
    }
    let mut response = request.send().await.map_err(transport_error)?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Err("service_auth"),
        408 | 504 => return Err("timeout"),
        429 | 500..=599 => return Err("service_unavailable"),
        _ => return Err("service_rejected"),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("service_response");
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "service_response")?;
    let text = body["text"].as_str().ok_or("service_response")?.trim();
    if text.is_empty() {
        return Err("no_speech");
    }
    Ok(text.to_owned())
}

/// Transcribe the WAV bytes with the given service and cancellation signal.
/// Returns only the final text or a stable error code. Dropping the future
/// cancels the client request. Audio already sent cannot be recalled.
pub(super) async fn transcribe(service: &Service, wav: Vec<u8>, signal: &AtomicU8) -> Transcript {
    let mut request = std::pin::pin!(upload(service, wav));
    loop {
        if signal.load(Ordering::Acquire) == CANCEL {
            return Err("cancelled");
        }
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(60), &mut request).await {
            return result;
        }
    }
}

#[cfg(test)]
mod tests;
