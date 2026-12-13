//! Remote covers for `<artwork src="auto">`: provider requests, response
//! shapes, and the image cache.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::log;
use crate::model::{Artwork, Show};
use crate::tts;
use crate::tts::config::{Backend, Kind};
use crate::tts::request;

use super::{DEFAULT_PROVIDER, GEMINI_MODEL, OPENAI_MODEL, OPENROUTER_MODEL, check_kind, key};

const GEMINI_REVISION: &str = "2026-05-20";
/// Bumped when a request or response shape changes, so stale covers are not
/// reused after an upgrade.
pub(super) const KEY_VERSION: &str = "1";

pub(super) fn generate(
    show: &Show,
    dir: &Path,
    config: &tts::Config,
    force: bool,
) -> Result<PathBuf> {
    let prompt = show
        .artwork_prompt
        .as_deref()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .context("artwork src=\"auto\" needs a prompt")?;
    let provider = show
        .artwork_provider
        .as_deref()
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .unwrap_or(DEFAULT_PROVIDER);
    let backend = config.providers.resolve(provider)?;
    check_kind(backend.kind, &backend.name)?;
    let model = show
        .artwork_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_model(backend.kind).to_string());
    let key = cache_key(&backend, &model, prompt);
    let path = dir.join(format!("{key}.png"));
    if path.exists() && !force {
        log::detail(&format!("image from cache · {key}"));
        return Ok(path);
    }
    log::detail(&format!(
        "image · {} · {model} · {} chars · {key}",
        backend.name,
        prompt.chars().count()
    ));
    let bytes = fetch(&backend, &model, prompt)
        .with_context(|| format!("image from {} with {model}", backend.name))?;
    write_image(&path, &bytes)?;
    Ok(path)
}

pub(super) fn cache_key(backend: &Backend, model: &str, prompt: &str) -> String {
    key(&[
        KEY_VERSION,
        Artwork::Auto.as_str(),
        backend.kind.as_str(),
        &backend.base_url,
        model,
        prompt,
    ])
}

fn default_model(kind: Kind) -> &'static str {
    match kind {
        Kind::Gemini => GEMINI_MODEL,
        Kind::OpenRouter => OPENROUTER_MODEL,
        _ => OPENAI_MODEL,
    }
}

fn fetch(backend: &Backend, model: &str, prompt: &str) -> Result<Vec<u8>> {
    let auth = backend.auth_header()?;
    match backend.kind {
        Kind::Gemini => {
            let endpoint = format!("{}/interactions", backend.base_url);
            let response = request::send_once(
                &endpoint,
                auth,
                &[("Api-Revision", GEMINI_REVISION)],
                &body_gemini(model, prompt),
                request::IMAGE,
            )?;
            gemini_image(&response)
        }
        Kind::OpenRouter => {
            let endpoint = format!("{}/images", backend.base_url);
            let response = request::send_once(
                &endpoint,
                auth,
                &[],
                &body_openrouter(model, prompt),
                request::IMAGE,
            )?;
            b64_image(&response, "OpenRouter")
        }
        _ => {
            let endpoint = format!("{}/images/generations", backend.base_url);
            let response = request::send_once(
                &endpoint,
                auth,
                &[],
                &body_openai(backend.kind, model, prompt),
                request::IMAGE,
            )?;
            openai_image(&response)
        }
    }
}

/// The real image endpoint returns base64 without being asked and rejects the
/// old `response_format` field; a compatible server may still need it.
pub(super) fn body_openai(kind: Kind, model: &str, prompt: &str) -> Value {
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": "1024x1024",
    });
    if kind == Kind::OpenAiCompatible {
        body["response_format"] = json!("b64_json");
    }
    body
}

pub(super) fn body_gemini(model: &str, prompt: &str) -> Value {
    json!({
        "model": model,
        "input": [{"type": "text", "text": prompt}],
        "response_format": {"type": "image", "aspect_ratio": "1:1", "image_size": "2K"},
    })
}

/// OpenRouter's own image route: a square image, inline base64. It passes the
/// model through to the routing layer; `aspect_ratio` is the only sizing field
/// every supported family understands.
pub(super) fn body_openrouter(model: &str, prompt: &str) -> Value {
    json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "aspect_ratio": "1:1",
        "response_format": "b64_json",
    })
}

fn openai_image(response: &[u8]) -> Result<Vec<u8>> {
    b64_image(response, "OpenAI")
}

fn b64_image(response: &[u8], name: &str) -> Result<Vec<u8>> {
    let json: Value =
        serde_json::from_slice(response).with_context(|| format!("{name} response is not JSON"))?;
    let data = json
        .pointer("/data/0/b64_json")
        .and_then(Value::as_str)
        .with_context(|| format!("{name} response without image data"))?;
    decode(data, name)
}

fn gemini_image(response: &[u8]) -> Result<Vec<u8>> {
    let json: Value = serde_json::from_slice(response).context("Gemini response is not JSON")?;
    let data = gemini_data(&json).context("Gemini response without an image")?;
    decode(data, "Gemini")
}

/// The first `model_output` step with an `image` block, else `output_image`.
fn gemini_data(json: &Value) -> Option<&str> {
    if let Some(steps) = json.get("steps").and_then(Value::as_array) {
        for step in steps {
            if step.get("type").and_then(Value::as_str) != Some("model_output") {
                continue;
            }
            let Some(content) = step.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(data) = block.get("data").and_then(Value::as_str)
                {
                    return Some(data);
                }
            }
        }
    }
    json.pointer("/output_image/data").and_then(Value::as_str)
}

fn decode(data: &str, name: &str) -> Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(data)
        .with_context(|| format!("{name} image is not Base64"))?;
    if bytes.is_empty() {
        bail!("{name} response without image data");
    }
    Ok(bytes)
}

fn write_image(path: &Path, bytes: &[u8]) -> Result<()> {
    let partial = path.with_extension(format!("{}.tmp.png", std::process::id()));
    std::fs::write(&partial, bytes)
        .with_context(|| format!("cannot write image: {}", partial.display()))?;
    std::fs::rename(&partial, path)
        .with_context(|| format!("cannot store image: {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(kind: Kind, base: &str) -> Backend {
        Backend {
            kind,
            name: "probe".to_string(),
            base_url: base.to_string(),
            key: crate::tts::config::ApiKey::None,
        }
    }

    #[test]
    fn openai_body_omits_response_format_but_compatible_keeps_it() {
        let openai = body_openai(Kind::OpenAi, "gpt-image-2.5-flare", "two microphones");
        assert_eq!(openai["model"], "gpt-image-2.5-flare");
        assert_eq!(openai["prompt"], "two microphones");
        assert_eq!(openai["n"], 1);
        assert_eq!(openai["size"], "1024x1024");
        assert!(openai.get("response_format").is_none(), "{openai}");

        let compatible = body_openai(
            Kind::OpenAiCompatible,
            "gpt-image-2.5-flare",
            "two microphones",
        );
        assert_eq!(compatible["response_format"], "b64_json");
    }

    #[test]
    fn openai_response_decodes_the_first_image() {
        let response = br#"{"data":[{"b64_json":"aGk="}]}"#;
        assert_eq!(openai_image(response).unwrap(), b"hi".to_vec());
        let missing = br#"{"data":[{}]}"#;
        assert!(
            openai_image(missing)
                .unwrap_err()
                .to_string()
                .contains("without image data")
        );
        let empty = br#"{"data":[{"b64_json":""}]}"#;
        assert!(openai_image(empty).is_err());
    }

    #[test]
    fn gemini_body_asks_for_a_square_image() {
        let body = body_gemini("gemini-nano-banana-3", "two microphones");
        assert_eq!(body["model"], "gemini-nano-banana-3");
        assert_eq!(body["input"][0]["type"], "text");
        assert_eq!(body["input"][0]["text"], "two microphones");
        assert_eq!(body["response_format"]["type"], "image");
        assert_eq!(body["response_format"]["aspect_ratio"], "1:1");
        assert_eq!(body["response_format"]["image_size"], "2K");
    }

    #[test]
    fn openrouter_body_is_square_and_inline() {
        let body = body_openrouter("openai/gpt-image-2.6-flare", "two microphones");
        assert_eq!(body["model"], "openai/gpt-image-2.6-flare");
        assert_eq!(body["prompt"], "two microphones");
        assert_eq!(body["n"], 1);
        assert_eq!(body["aspect_ratio"], "1:1");
        assert_eq!(body["response_format"], "b64_json");
    }

    #[test]
    fn openrouter_response_decodes_like_the_openai_shape() {
        let response = br#"{"created":1,"data":[{"b64_json":"aGk=","media_type":"image/png"}]}"#;
        assert_eq!(b64_image(response, "OpenRouter").unwrap(), b"hi".to_vec());
    }

    #[test]
    fn gemini_response_reads_the_model_output_step() {
        let response = br#"{"steps":[{"type":"thought","content":[]},{"type":"model_output","content":[{"type":"text","text":"x"},{"type":"image","data":"aGk="}]}]}"#;
        assert_eq!(gemini_image(response).unwrap(), b"hi".to_vec());
    }

    #[test]
    fn gemini_response_falls_back_to_output_image() {
        let response = br#"{"output_image":{"data":"aGk="}}"#;
        assert_eq!(gemini_image(response).unwrap(), b"hi".to_vec());
        let missing = br#"{"steps":[]}"#;
        assert!(
            gemini_image(missing)
                .unwrap_err()
                .to_string()
                .contains("without an image")
        );
    }

    #[test]
    fn the_key_covers_version_kind_base_model_and_prompt() {
        let here = cache_key(
            &backend(Kind::OpenAi, "https://api.openai.com/v1"),
            "m",
            "p",
        );
        assert_eq!(
            here,
            cache_key(
                &backend(Kind::OpenAi, "https://api.openai.com/v1"),
                "m",
                "p"
            )
        );
        assert_ne!(
            here,
            cache_key(
                &backend(Kind::Gemini, "https://api.openai.com/v1"),
                "m",
                "p"
            )
        );
        assert_ne!(
            here,
            cache_key(&backend(Kind::OpenAi, "https://other.example/v1"), "m", "p")
        );
        assert_ne!(
            here,
            cache_key(
                &backend(Kind::OpenAi, "https://api.openai.com/v1"),
                "n",
                "p"
            )
        );
        assert_ne!(
            here,
            cache_key(
                &backend(Kind::OpenAi, "https://api.openai.com/v1"),
                "m",
                "q"
            )
        );
        assert_eq!(here.len(), 16);
        assert_ne!(here, {
            key(&[
                "other-version",
                Artwork::Auto.as_str(),
                Kind::OpenAi.as_str(),
                "https://api.openai.com/v1",
                "m",
                "p",
            ])
        });
    }
}
