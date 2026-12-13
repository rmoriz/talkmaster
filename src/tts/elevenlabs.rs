use anyhow::Result;
use serde_json::{Value, json};

use crate::model::Voice;
use crate::tts::config::Backend;
use crate::tts::to_mix_rate;

use super::request;

/// The API takes the voice ID in the path and the format as a query parameter.
/// `pcm_24000` is the pipeline's own format; the default would be MP3.
pub fn request_url(base: &str, voice_id: &str) -> String {
    format!(
        "{}/text-to-speech/{}?output_format=pcm_24000",
        base.trim_end_matches('/'),
        encode_segment(voice_id)
    )
}

fn encode_segment(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

pub fn body(voice: &Voice, text: &str) -> Value {
    json!({
        "text": text,
        "model_id": voice.model,
    })
}

pub fn synthesize(backend: &Backend, voice: &Voice, text: &str) -> Result<Vec<u8>> {
    let url = url_for(backend, voice);
    let bytes = request::post_json(&url, backend.auth_header()?, &body(voice, text))?;
    as_pcm(&bytes)
}

/// The document's `name` is the voice ID; `voice.id` is the PODML id of the
/// voice element and must never reach the URL.
fn url_for(backend: &Backend, voice: &Voice) -> String {
    request_url(&backend.base_url, &voice.name)
}

/// The body is raw PCM. A RIFF header means a proxy or the API answered with a
/// container after all; that has to be decoded rather than cached as samples.
pub fn as_pcm(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(b"RIFF") {
        to_mix_rate(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "elevenlabs".into(),
            model: "eleven_v4".into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn request_url_carries_the_voice_path_and_pcm_format() {
        assert_eq!(
            request_url("https://api.elevenlabs.io/v1", "JBFqnCBsd6RMkjVDRZzb"),
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=pcm_24000"
        );
        assert_eq!(
            request_url("https://api.elevenlabs.io/v1/", "JBFqnCBsd6RMkjVDRZzb"),
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=pcm_24000"
        );
    }

    #[test]
    fn request_url_encodes_the_voice_id() {
        assert_eq!(
            request_url("https://x/v1", "a b/c"),
            "https://x/v1/text-to-speech/a%20b%2Fc?output_format=pcm_24000"
        );
    }

    #[test]
    fn body_carries_text_and_model_only() {
        assert_eq!(
            body(&voice("JBFqnCBsd6RMkjVDRZzb"), "Hallo."),
            serde_json::json!({"text": "Hallo.", "model_id": "eleven_v4"})
        );
    }

    #[test]
    fn raw_pcm_passes_through() {
        let pcm = vec![1u8, 2, 3, 4];
        assert_eq!(as_pcm(&pcm).unwrap(), pcm);
    }

    #[test]
    fn url_for_uses_the_voice_name_not_the_id() {
        let backend = crate::tts::config::Backend {
            kind: crate::tts::config::Kind::ElevenLabs,
            name: "elevenlabs".into(),
            base_url: "https://api.elevenlabs.io/v1".into(),
            key: crate::tts::config::ApiKey::None,
        };
        let mut spoken = voice("JBFqnCBsd6RMkjVDRZzb");
        spoken.id = "not-the-voice-id".into();
        assert_eq!(
            url_for(&backend, &spoken),
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=pcm_24000"
        );
    }

    fn have_ffmpeg() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn a_riff_body_is_converted() {
        if !have_ffmpeg() {
            eprintln!("übersprungen: kein ffmpeg");
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "talkmaster-elevenlabs-{}.wav",
            std::process::id()
        ));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.1",
                "-ar",
                "8000",
                "-ac",
                "2",
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let wav = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let pcm = as_pcm(&wav).unwrap();
        assert!(!pcm.is_empty());
        assert!(!pcm.starts_with(b"RIFF"));
        assert_eq!(pcm.len() % 2, 0);
    }
}
