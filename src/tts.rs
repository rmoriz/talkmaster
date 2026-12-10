use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::log;
use crate::model::*;

pub const TTS_RATE: u32 = 24_000;

pub struct Config {
    pub endpoint: String,
    pub api_key: Option<String>,
    pub provider: Option<String>,
    pub force: bool,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            endpoint: std::env::var("TALKMASTER_TTS_ENDPOINT")
                .unwrap_or_else(|_| "https://openrouter.ai/api/v1/audio/speech".to_string()),
            api_key: std::env::var("OPENROUTER_API_KEY").ok(),
            provider: None,
            force: false,
        }
    }
}

pub fn synthesize(
    episode: &Episode,
    speech: &mut Speech,
    config: &Config,
    cache: &Path,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let voice = episode
        .voice(&speech.speaker)
        .with_context(|| format!("unbekannte Stimme: {}", speech.speaker))?
        .clone();
    let style = speech.style.style.clone().or_else(|| voice.style.clone());
    let speed = speech.style.speed.or(voice.speed).unwrap_or(1.0);
    let pitch = speech.style.pitch.or(voice.pitch).unwrap_or(0.0);
    let lang = speech
        .style
        .lang
        .clone()
        .or_else(|| voice.lang.clone())
        .unwrap_or_else(|| episode.lang.clone());

    if speed != 1.0 && !(0.5..=2.0).contains(&speed) {
        let note = format!("Geschwindigkeit {speed} wird auf 0.5..2 begrenzt");
        if !warnings.contains(&note) {
            warnings.push(note);
        }
    }
    if pitch != 0.0 {
        let note = "pitch wird noch nicht umgesetzt".to_string();
        if !warnings.contains(&note) {
            warnings.push(note);
        }
    }

    std::fs::create_dir_all(cache)
        .with_context(|| format!("Cache-Verzeichnis fehlt: {}", cache.display()))?;

    let provider = config
        .provider
        .clone()
        .unwrap_or_else(|| voice.provider.clone());
    log::trace(&format!(
        "voice {} · {}/{} · name={} · style={} · speed={} · pitch={} · lang={}",
        speech.speaker,
        provider,
        voice.model,
        voice.name,
        style.as_deref().unwrap_or("-"),
        speed,
        pitch,
        lang
    ));
    let mut files = Vec::new();
    let mut durations = Vec::new();

    for unit in &speech.units {
        let key = unit_key(&unit.text, &provider, &voice, style.as_deref(), speed, pitch, &lang);
        let file = cache.join(format!("{key}.wav"));
        let cached = !config.force && file.exists();
        log::detail(&format!(
            "unit {} · {} chars · {} · {key}",
            speech.speaker,
            unit.text.chars().count(),
            if cached { "cache" } else { "synthesize" }
        ));
        if !cached {
            let pcm = match provider.as_str() {
                "silent" => silent(&unit.text),
                "openrouter" => openrouter(&unit.text, &voice, style.as_deref(), config)?,
                other => bail!("unbekannter TTS-Anbieter: {other}"),
            };
            write_wav(&file, &pcm)?;
        }
        let raw = wav_duration(&file)?;
        log::trace(&format!("  {:.2}s {key}", raw));
        durations.push(raw / speed.clamp(0.5, 2.0));
        files.push(file);
    }

    speech.unit_files = files;
    speech.unit_durations = durations;
    Ok(())
}

fn unit_key(
    text: &str,
    provider: &str,
    voice: &Voice,
    style: Option<&str>,
    speed: f64,
    pitch: f64,
    lang: &str,
) -> String {
    let mut hasher = Sha256::new();
    for part in [
        text,
        provider,
        &voice.provider,
        &voice.model,
        &voice.name,
        style.unwrap_or(""),
        lang,
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hasher.update(speed.to_be_bytes());
    hasher.update(pitch.to_be_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..12])
}

fn silent(text: &str) -> Vec<u8> {
    let seconds = ((text.chars().count() as f64) * 0.06).clamp(0.4, 600.0);
    vec![0u8; (seconds * TTS_RATE as f64 * 2.0) as usize]
}

fn openrouter(text: &str, voice: &Voice, style: Option<&str>, config: &Config) -> Result<Vec<u8>> {
    let key = config
        .api_key
        .as_ref()
        .context("OPENROUTER_API_KEY ist nicht gesetzt")?;
    let mut body = serde_json::json!({
        "model": voice.model,
        "input": text,
        "voice": voice.name,
        "response_format": "pcm",
    });
    if let Some(style) = style {
        body["instructions"] = serde_json::Value::String(style.to_string());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut last = String::new();
    for attempt in 0..3 {
        let response = client
            .post(&config.endpoint)
            .header("Authorization", format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .header("User-Agent", "talkmaster/0.1")
            .json(&body)
            .send();
        match response {
            Ok(response) => {
                let status = response.status();
                let bytes = response.bytes().unwrap_or_default();
                if status.is_success() {
                    if bytes.is_empty() {
                        bail!("leere Audio-Antwort");
                    }
                    return Ok(bytes.to_vec());
                }
                last = format!(
                    "HTTP {}: {}",
                    status.as_u16(),
                    String::from_utf8_lossy(&bytes)
                );
                if !(status.as_u16() == 429 || status.is_server_error()) {
                    bail!("{last}");
                }
            }
            Err(error) => last = error.to_string(),
        }
        std::thread::sleep(Duration::from_secs(2 * (attempt + 1)));
    }
    bail!("Sprachausgabe scheitert: {last}")
}

fn write_wav(path: &Path, pcm: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create(path)
        .with_context(|| format!("kann nicht schreiben: {}", path.display()))?;
    let data_len = pcm.len() as u32;
    let byte_rate = TTS_RATE * 2;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data_len).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&TTS_RATE.to_le_bytes())?;
    file.write_all(&byte_rate.to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_len.to_le_bytes())?;
    file.write_all(pcm)?;
    Ok(())
}

pub fn wav_duration(path: &Path) -> Result<f64> {
    let bytes = std::fs::read(path).with_context(|| format!("WAV fehlt: {}", path.display()))?;
    let data = bytes.len().saturating_sub(44) as f64;
    Ok(data / 2.0 / TTS_RATE as f64)
}

pub fn cache_dir(root: &Path) -> PathBuf {
    root.join(".talkmaster").join("cache")
}
