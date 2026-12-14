use anyhow::Result;
use serde_json::{Value, json};

use crate::model::Voice;
use crate::tts::config::{Backend, Kind};
use crate::tts::to_mix_rate;

use super::request;

/// Speech through the OpenAI `/audio/speech` shape. Compatible servers share
/// the body but may accept more than the real endpoint does.
pub fn synthesize(
    backend: &Backend,
    voice: &Voice,
    text: &str,
    style: Option<&str>,
    lang: &str,
) -> Result<Vec<u8>> {
    let endpoint = backend.endpoint(&voice.model);
    let body = body(backend.kind, voice, text, style, lang);
    let bytes = request::post_json(&endpoint, backend.auth_header()?, &body)?;
    // A compatible server may answer a pcm request with a WAV file. Converting
    // it here keeps `write_wav` from wrapping a second header around it.
    if needs_conversion(&bytes) {
        to_mix_rate(&bytes)
    } else {
        Ok(bytes)
    }
}

/// The request body. Only a model that implements `instructions` gets them;
/// `tts-1` came before the field and rejects it, while a compatible server is
/// assumed to follow its own catalogue.
pub fn body(kind: Kind, voice: &Voice, text: &str, style: Option<&str>, lang: &str) -> Value {
    let mut body = json!({
        "model": voice.model,
        "input": text,
        "voice": voice.name,
        "response_format": "pcm",
    });
    if honors_instructions(kind, &voice.model)
        && let Some(instructions) = super::lang::instructions(style, lang)
    {
        body["instructions"] = Value::String(instructions);
    }
    body
}

fn honors_instructions(kind: Kind, model: &str) -> bool {
    match kind {
        Kind::OpenAi => !matches!(model, "tts-1" | "tts-1-hd"),
        _ => true,
    }
}

/// A WAV response announces itself with `RIFF`; raw PCM does not.
pub fn needs_conversion(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::config::Kind;

    fn voice(model: &str, name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "openai".into(),
            model: model.into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn body_carries_pcm_voice_and_instructions() {
        let body = body(
            Kind::OpenAi,
            &voice("gpt-4o-mini-tts", "marin"),
            "Hello.",
            Some("warm"),
            "en",
        );
        assert_eq!(body["model"], "gpt-4o-mini-tts");
        assert_eq!(body["input"], "Hello.");
        assert_eq!(body["voice"], "marin");
        assert_eq!(body["response_format"], "pcm");
        assert_eq!(body["instructions"], "warm Speak English.");
    }

    #[test]
    fn style_is_optional_and_tts1_never_gets_instructions() {
        let no_style = body(
            Kind::OpenAi,
            &voice("gpt-4o-mini-tts", "marin"),
            "Hello.",
            None,
            "xx",
        );
        assert!(no_style.get("instructions").is_none());
        let tts1 = body(
            Kind::OpenAi,
            &voice("tts-1", "alloy"),
            "Hello.",
            Some("warm"),
            "de",
        );
        assert!(tts1.get("instructions").is_none());
        let compatible = body(
            Kind::OpenAiCompatible,
            &voice("tts-1", "alloy"),
            "Hello.",
            Some("warm"),
            "de",
        );
        assert_eq!(compatible["instructions"], "warm Sprich Deutsch.");
    }

    #[test]
    fn the_document_language_reaches_the_instructions() {
        let german = body(
            Kind::OpenAi,
            &voice("gpt-4o-mini-tts", "marin"),
            "Hallo.",
            None,
            "de",
        );
        assert_eq!(german["instructions"], "Sprich Deutsch.");
        let unknown = body(
            Kind::OpenAi,
            &voice("gpt-4o-mini-tts", "marin"),
            "Hello.",
            None,
            "xx",
        );
        assert!(unknown.get("instructions").is_none());
    }

    #[test]
    fn riff_bodies_need_conversion() {
        assert!(needs_conversion(b"RIFF\x24\x00\x00\x00WAVE"));
        assert!(!needs_conversion(&[0x00, 0x01, 0x02, 0x03]));
    }
}
