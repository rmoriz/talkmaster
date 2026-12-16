use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// How a request kind words its own failures, so an image request does not
/// report a speech problem.
#[derive(Clone, Copy, Debug)]
pub struct Wording {
    /// The operation, part of the final message after the retries.
    pub subject: &'static str,
    /// The payload, part of the empty-response message.
    pub empty: &'static str,
}

pub const SPEECH: Wording = Wording {
    subject: "Speech synthesis",
    empty: "audio",
};

pub const IMAGE: Wording = Wording {
    subject: "Image generation",
    empty: "image",
};

/// Identifies the renderer to provider APIs, version from the crate itself.
const USER_AGENT: &str = concat!("talkmaster.org (", env!("CARGO_PKG_VERSION"), ")");

/// OpenRouter ignores the User-Agent for app attribution: `HTTP-Referer` is the
/// app identity, and the title is the name shown in its rankings and analytics.
pub const OPENROUTER_HEADERS: &[(&str, &str)] = &[
    ("HTTP-Referer", "https://talkmaster.org"),
    (
        "X-OpenRouter-Title",
        concat!("talkmaster.org (", env!("CARGO_PKG_VERSION"), ")"),
    ),
];

static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();

/// The one blocking client shared by every provider request. Timeouts stay on
/// the individual requests, so each route keeps its own budget.
fn shared_client() -> Result<&'static reqwest::blocking::Client> {
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::blocking::Client::builder().build()?;
    let _ = CLIENT.set(client);
    Ok(CLIENT.get().expect("client was just set"))
}

/// POST a JSON body and return the raw response. Rate limits, server-side
/// failures, and transport errors are retried a few times with growing pauses;
/// a rejected request fails right away with the provider's own message.
pub fn post_json(url: &str, auth: Option<(&'static str, String)>, body: &Value) -> Result<Vec<u8>> {
    send(url, auth, &[], body, SPEECH)
}

/// The same request with extra headers and the caller's own wording. The Gemini
/// image route needs an API revision header that no speech request sends.
pub fn send(
    url: &str,
    auth: Option<(&'static str, String)>,
    headers: &[(&'static str, &'static str)],
    body: &Value,
    wording: Wording,
) -> Result<Vec<u8>> {
    let client = shared_client()?;
    let auth = auth
        .as_ref()
        .map(|(header, value)| (*header, value.as_str()));
    let mut last = String::new();
    for attempt in 0..3 {
        let mut request = client
            .post(url)
            .timeout(Duration::from_secs(120))
            .header("Content-Type", "application/json")
            .header("User-Agent", USER_AGENT)
            .json(body);
        for (header, value) in headers {
            request = request.header(*header, *value);
        }
        if let Some((header, value)) = auth {
            request = request.header(header, value);
        }
        let exchange = match request.send() {
            Ok(response) => {
                let status = response.status();
                response.bytes().map(|bytes| (status, bytes))
            }
            Err(error) => Err(error),
        };
        let (status, bytes) = match exchange {
            Ok(exchange) => exchange,
            Err(error) => {
                // A dropped connection is worth another try; the loop decides
                // how often, and the last attempt leaves the error as it is.
                last = error.to_string();
                pause(attempt);
                continue;
            }
        };
        if status.is_success() {
            if bytes.is_empty() {
                bail!("empty {} response", wording.empty);
            }
            return Ok(bytes.to_vec());
        }
        let code = status.as_u16();
        last = describe_error(code, &bytes);
        if !retryable(code) {
            bail!("{last}");
        }
        pause(attempt);
    }
    bail!("{} failed: {last}", wording.subject)
}

/// One request, no retry. Image generation is billed and not idempotent, so a
/// second call would buy a second picture; the timeout is generous because a
/// large model can think for minutes.
pub fn send_once(
    url: &str,
    auth: Option<(&'static str, String)>,
    headers: &[(&'static str, &'static str)],
    body: &Value,
    wording: Wording,
) -> Result<Vec<u8>> {
    let client = shared_client()?;
    let mut request = client
        .post(url)
        .timeout(Duration::from_secs(300))
        .header("Content-Type", "application/json")
        .header("User-Agent", USER_AGENT)
        .json(body);
    for (header, value) in headers {
        request = request.header(*header, *value);
    }
    if let Some((header, value)) = auth {
        request = request.header(header, value);
    }
    let response = request
        .send()
        .with_context(|| format!("{} failed: transport error", wording.subject))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .with_context(|| format!("{} failed: response not readable", wording.subject))?;
    if status.is_success() {
        if bytes.is_empty() {
            bail!("empty {} response", wording.empty);
        }
        return Ok(bytes.to_vec());
    }
    bail!(
        "{} failed: {}",
        wording.subject,
        describe_error(status.as_u16(), &bytes)
    )
}

/// Wait before the next attempt. The third attempt is the last one and is not
/// followed by a pause.
fn pause(attempt: usize) {
    if attempt < 2 {
        std::thread::sleep(Duration::from_secs(2 * (attempt as u64 + 1)));
    }
}

/// Retry only what a moment's wait can fix: rate limits and server faults. A
/// rejected request will be rejected again.
fn retryable(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

/// The provider's own error message when there is one, the raw exchange
/// otherwise. The status stays in front either way, so a rejected request and
/// an exhausted retry read the same.
pub fn describe_error(status: u16, body: &[u8]) -> String {
    if let Ok(json) = serde_json::from_slice::<Value>(body) {
        for pointer in [
            "/error/message",
            "/detail/message",
            "/detail",
            "/detail/0/msg",
        ] {
            if let Some(message) = json.pointer(pointer).and_then(Value::as_str) {
                return format!("HTTP {status}: {message}");
            }
        }
    }
    format!("HTTP {status}: {}", String::from_utf8_lossy(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_client_is_reused() {
        let first = shared_client().unwrap();
        let second = shared_client().unwrap();
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn provider_errors_are_unwrapped() {
        let body = br#"{"error":{"message":"model not found"}}"#;
        let described = describe_error(404, body);
        assert!(described.starts_with("HTTP 404: "), "{described}");
        assert!(described.contains("model not found"));
        assert!(describe_error(500, b"boom").contains("boom"));
    }

    #[test]
    fn elevenlabs_errors_are_unwrapped() {
        let nested = br#"{"detail":{"status":"invalid_request","message":"voice_id not found"}}"#;
        assert_eq!(describe_error(404, nested), "HTTP 404: voice_id not found");

        let plain = br#"{"detail":"invalid api key"}"#;
        assert_eq!(describe_error(401, plain), "HTTP 401: invalid api key");

        // A wrong model or an over-long unit is a 422 whose detail is a list.
        let listed =
            br#"{"detail":[{"loc":["body","model_id"],"msg":"model not found","type":"value_error"}]}"#;
        assert_eq!(describe_error(422, listed), "HTTP 422: model not found");
    }

    #[test]
    fn only_rate_limits_and_server_errors_are_retried() {
        assert!(retryable(429));
        assert!(retryable(500));
        assert!(retryable(503));
        assert!(!retryable(400));
        assert!(!retryable(404));
        assert!(!retryable(422));
    }

    #[test]
    fn user_agent_carries_the_crate_version() {
        assert_eq!(
            USER_AGENT,
            format!("talkmaster.org ({})", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn openrouter_attribution_names_the_app_and_version() {
        assert!(OPENROUTER_HEADERS.contains(&("HTTP-Referer", "https://talkmaster.org")));
        assert_eq!(
            OPENROUTER_HEADERS
                .iter()
                .find(|(name, _)| *name == "X-OpenRouter-Title")
                .map(|(_, value)| *value),
            Some(USER_AGENT)
        );
    }

    #[test]
    fn image_wording_does_not_mention_speech() {
        assert_eq!(SPEECH.subject, "Speech synthesis");
        assert_eq!(SPEECH.empty, "audio");
        assert_eq!(IMAGE.subject, "Image generation");
        assert_eq!(IMAGE.empty, "image");
    }
}
