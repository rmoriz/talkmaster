use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::model::Voice;
use crate::tts::config::Backend;
use crate::tts::to_mix_rate;

use super::openai;
use super::request;

/// Speech through the Gemini `generateContent` shape. The reply wraps the audio
/// in base64 instead of sending it as the body.
pub fn synthesize(
    backend: &Backend,
    voice: &Voice,
    text: &str,
    style: Option<&str>,
) -> Result<Vec<u8>> {
    let endpoint = backend.endpoint(&voice.model);
    let bytes = request::post_json(&endpoint, backend.auth_header()?, &body(voice, text, style))?;
    decode(&bytes)
}

/// The request body. `AUDIO_WAV` makes the response state its own sample format,
/// so a model that ignores it is the only case left to assume.
pub fn body(voice: &Voice, text: &str, style: Option<&str>) -> Value {
    let mut part = json!({"text": text});
    // `speech_metadata` stays snake_case while the config below is camelCase:
    // each side is spelled the way the API spells it.
    if let Some(style) = style.map(str::trim).filter(|style| !style.is_empty()) {
        part["speech_metadata"] = json!({"style": style});
    }
    json!({
        "contents": [{"role": "user", "parts": [part]}],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "responseFormat": {"audio": {"mimeType": "AUDIO_WAV", "sampleRate": 24000}},
            "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice.name}}}
        }
    })
}

/// The audio of the first part that carries any. A part without `inlineData` is
/// text or another modality and is skipped.
pub fn inline_audio(json: &Value) -> Result<&str> {
    json.pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .and_then(|parts| {
            parts
                .iter()
                .find_map(|part| part.pointer("/inlineData/data")?.as_str())
        })
        .context("Gemini response without audio")
}

/// The response body to PCM. A WAV reply is levelled to the mix rate; anything
/// else is taken as 24 kHz mono 16-bit little-endian, which is what a model
/// without WAV support returns.
pub fn decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let json: Value = serde_json::from_slice(bytes).context("Gemini response is not JSON")?;
    let data = inline_audio(&json)?;
    let pcm = STANDARD
        .decode(data)
        .context("Gemini audio is not Base64")?;
    // An empty payload would otherwise become a silent 44-byte WAV that the
    // cache keeps forever.
    if pcm.is_empty() {
        bail!("Gemini response without audio");
    }
    if openai::needs_conversion(&pcm) {
        to_mix_rate(&pcm)
    } else {
        Ok(pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(model: &str, name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "gemini".into(),
            model: model.into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn body_asks_for_wav_and_the_named_voice() {
        let body = body(
            &voice("gemini-3.8-flash-tts", "Kore"),
            "Hello.",
            Some("calm"),
        );
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Hello.");
        assert_eq!(
            body["contents"][0]["parts"][0]["speech_metadata"]["style"],
            "calm"
        );
        assert_eq!(body["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(
            body["generationConfig"]["responseFormat"]["audio"]["mimeType"],
            "AUDIO_WAV"
        );
        assert_eq!(
            body["generationConfig"]["responseFormat"]["audio"]["sampleRate"],
            24000
        );
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Kore"
        );
    }

    #[test]
    fn speech_metadata_is_omitted_without_style() {
        let body = body(&voice("gemini-3.8-flash-tts", "Kore"), "Hello.", None);
        assert!(
            body["contents"][0]["parts"][0]
                .get("speech_metadata")
                .is_none()
        );
    }

    #[test]
    fn inline_audio_finds_the_first_audio_part() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"text":"x"},{"inlineData":{"data":"aGk="}}]}}]}"#,
        )
        .unwrap();
        assert_eq!(inline_audio(&json).unwrap(), "aGk=");
    }

    #[test]
    fn headerless_audio_passes_through() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"inlineData":{"data":"aGk="}}]}}]}"#,
        )
        .unwrap();
        let bytes = serde_json::to_vec(&json).unwrap();
        assert_eq!(decode(&bytes).unwrap(), b"hi".to_vec());
    }

    #[test]
    fn missing_audio_is_an_error() {
        let json: serde_json::Value =
            serde_json::from_str(r#"{"candidates":[{"content":{"parts":[{"text":"x"}]}}]}"#)
                .unwrap();
        let bytes = serde_json::to_vec(&json).unwrap();
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn empty_audio_is_an_error() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"inlineData":{"data":""}}]}}]}"#,
        )
        .unwrap();
        let bytes = serde_json::to_vec(&json).unwrap();
        let error = decode(&bytes).unwrap_err();
        assert!(
            error.to_string().contains("Gemini response without audio"),
            "{error}"
        );
    }
}
