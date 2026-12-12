use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;

/// POST a JSON body and return the raw response. Rate limits and server-side
/// failures are retried a few times with growing pauses; a rejected request
/// fails right away with the provider's own message.
pub fn post_json(
    url: &str,
    auth: Option<(&'static str, String)>,
    body: &Value,
) -> Result<Vec<u8>> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let auth = auth
        .as_ref()
        .map(|(header, value)| (*header, value.as_str()));
    let mut last = String::new();
    for attempt in 0..3 {
        let mut request = client
            .post(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", "talkmaster/0.1")
            .json(body);
        if let Some((header, value)) = auth {
            request = request.header(header, value);
        }
        match request.send() {
            Ok(response) => {
                let status = response.status();
                let bytes = response.bytes().unwrap_or_default();
                if status.is_success() {
                    if bytes.is_empty() {
                        bail!("leere Audio-Antwort");
                    }
                    return Ok(bytes.to_vec());
                }
                let code = status.as_u16();
                last = describe_error(code, &bytes);
                if !(code == 429 || status.is_server_error()) {
                    bail!("{last}");
                }
            }
            Err(error) => last = error.to_string(),
        }
        std::thread::sleep(Duration::from_secs(2 * (attempt + 1)));
    }
    bail!("Sprachausgabe scheitert: {last}")
}

/// The provider's own error message when there is one, the raw exchange
/// otherwise.
pub fn describe_error(status: u16, body: &[u8]) -> String {
    if let Ok(json) = serde_json::from_slice::<Value>(body)
        && let Some(message) = json.pointer("/error/message").and_then(Value::as_str)
    {
        return message.to_string();
    }
    format!("HTTP {status}: {}", String::from_utf8_lossy(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_errors_are_unwrapped() {
        let body = br#"{"error":{"message":"model not found"}}"#;
        assert!(describe_error(404, body).contains("model not found"));
        assert!(describe_error(500, b"boom").contains("boom"));
    }
}
