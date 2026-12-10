use std::io::Write;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    pub jobs: usize,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            endpoint: std::env::var("TALKMASTER_TTS_ENDPOINT")
                .unwrap_or_else(|_| "https://openrouter.ai/api/v1/audio/speech".to_string()),
            api_key: std::env::var("OPENROUTER_API_KEY").ok(),
            provider: None,
            force: false,
            jobs: std::env::var("TALKMASTER_JOBS")
                .ok()
                .and_then(|jobs| jobs.parse().ok())
                .unwrap_or(4),
        }
    }
}

/// One synthesis request. Everything is resolved while the timeline is still
/// borrowed immutably, so the worker threads never touch the document.
struct UnitJob {
    key: String,
    text: String,
    file: PathBuf,
    voice: Voice,
    style: Option<String>,
    speed: f64,
    pitch: f64,
    lang: String,
    provider: String,
    cached: bool,
    /// Index of an earlier job with the same key. Duplicates share its file and
    /// must not be fetched twice.
    duplicate_of: Option<usize>,
}

/// Synthesize every unit of the document, `config.jobs` requests at a time.
/// Units are content-addressed and independent, so only the assignment back to
/// the timeline needs the document order.
pub fn synthesize_all(
    episode: &mut Episode,
    root: &Path,
    config: &Config,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let cache = cache_dir(root);
    std::fs::create_dir_all(&cache)
        .with_context(|| format!("Cache-Verzeichnis fehlt: {}", cache.display()))?;

    let mut collector = Collector {
        config,
        cache: &cache,
        warnings,
        jobs: Vec::new(),
        spans: Vec::new(),
        seen: HashMap::new(),
    };
    collector.walk(episode, &episode.timeline)?;
    let workers = config.jobs.clamp(1, collector.jobs.len().max(1));
    log::detail(&format!(
        "{} Einheit(en), {workers} parallel",
        collector.jobs.len()
    ));
    let results = execute(&collector.jobs, workers, config);
    let mut cursor = 0;
    assign(
        &mut episode.timeline,
        &collector.jobs,
        &results,
        &collector.spans,
        &mut cursor,
    )
}

/// Walks the timeline and resolves every unit into a job. The document order of
/// `spans` is what `assign` relies on later.
struct Collector<'a> {
    config: &'a Config,
    cache: &'a Path,
    warnings: &'a mut Vec<String>,
    jobs: Vec<UnitJob>,
    spans: Vec<(usize, usize)>,
    seen: HashMap<String, usize>,
}

impl Collector<'_> {
    fn walk(&mut self, episode: &Episode, node: &Node) -> Result<()> {
        match node {
            Node::Seq(container) | Node::Par(container) => {
                for child in &container.children {
                    self.walk(episode, child)?;
                }
            }
            Node::Ad(ad) => {
                for child in &ad.children {
                    self.walk(episode, child)?;
                }
            }
            Node::Speech(speech) => {
                let start = self.jobs.len();
                self.speech(episode, speech)?;
                self.spans.push((start, self.jobs.len() - start));
            }
            _ => {}
        }
        Ok(())
    }

    fn speech(&mut self, episode: &Episode, speech: &Speech) -> Result<()> {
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
            if !self.warnings.contains(&note) {
                self.warnings.push(note);
            }
        }
        if pitch != 0.0 {
            let note = "pitch wird noch nicht umgesetzt".to_string();
            if !self.warnings.contains(&note) {
                self.warnings.push(note);
            }
        }

        let provider = self
            .config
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

        for unit in &speech.units {
            let key = unit_key(
                &unit.text,
                &provider,
                &voice,
                style.as_deref(),
                speed,
                pitch,
                &lang,
            );
            let file = self.cache.join(format!("{key}.wav"));
            let duplicate_of = self.seen.get(&key).copied();
            if duplicate_of.is_none() {
                self.seen.insert(key.clone(), self.jobs.len());
            }
            let cached = duplicate_of.is_none() && !self.config.force && file.exists();
            log::detail(&format!(
                "unit {} · {} chars · {} · {key}",
                speech.speaker,
                unit.text.chars().count(),
                match (duplicate_of.is_some(), cached) {
                    (true, _) => "doppelt",
                    (false, true) => "cache",
                    (false, false) => "synthesize",
                }
            ));
            self.jobs.push(UnitJob {
                key,
                text: unit.text.clone(),
                file,
                voice: voice.clone(),
                style: style.clone(),
                speed,
                pitch,
                lang: lang.clone(),
                provider: provider.clone(),
                cached,
                duplicate_of,
            });
        }
        Ok(())
    }
}

/// Drain the job list from `workers` threads. Cached units are skipped and stay
/// `None`; everything else records its own outcome.
fn execute(
    jobs: &[UnitJob],
    workers: usize,
    config: &Config,
) -> Vec<Mutex<Option<Result<()>>>> {
    let results: Vec<Mutex<Option<Result<()>>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(index) else {
                        break;
                    };
                    if job.cached || job.duplicate_of.is_some() {
                        continue;
                    }
                    let outcome = synthesize_unit(job, config);
                    if let Ok(mut slot) = results[index].lock() {
                        *slot = Some(outcome);
                    }
                }
            });
        }
    });
    results
}

fn synthesize_unit(job: &UnitJob, config: &Config) -> Result<()> {
    let pcm = match job.provider.as_str() {
        "silent" => silent(&job.text),
        "openrouter" => {
            openrouter(&job.text, &job.voice, job.style.as_deref(), config)?
        }
        other => bail!("unbekannter TTS-Anbieter: {other}"),
    };
    write_wav(&job.file, &pcm)
}

fn assign(
    node: &mut Node,
    jobs: &[UnitJob],
    results: &[Mutex<Option<Result<()>>>],
    spans: &[(usize, usize)],
    cursor: &mut usize,
) -> Result<()> {
    match node {
        Node::Seq(container) | Node::Par(container) => {
            for child in &mut container.children {
                assign(child, jobs, results, spans, cursor)?;
            }
        }
        Node::Ad(ad) => {
            for child in &mut ad.children {
                assign(child, jobs, results, spans, cursor)?;
            }
        }
        Node::Speech(speech) => {
            let (start, len) = *spans
                .get(*cursor)
                .context("Timeline weicht von der Synthese ab")?;
            *cursor += 1;
            let mut files = Vec::with_capacity(len);
            let mut durations = Vec::with_capacity(len);
            for (offset, job) in jobs[start..start + len].iter().enumerate() {
                let source = job.duplicate_of.unwrap_or(start + offset);
                if !job.cached && job.duplicate_of.is_none() {
                    let outcome = results[source]
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    match outcome {
                        Some(Ok(())) => {}
                        Some(Err(error)) => return Err(error),
                        None => bail!("Einheit ohne Ergebnis: {}", job.key),
                    }
                }
                files.push(jobs[source].file.clone());
                durations.push(wav_duration(&jobs[source].file)? / job.speed.clamp(0.5, 2.0));
            }
            speech.unit_files = files;
            speech.unit_durations = durations;
        }
        _ => {}
    }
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
        if describes_voice_in_input(&voice.model) {
            "prompt-wav"
        } else {
            "catalog-pcm"
        },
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

/// Models without a voice catalogue. They take the speaker as a described
/// prompt in `input` and either ignore `voice` (qwen-audio-3.1-tts-next
/// rejects nothing, it just drops the field) or are routed to a provider that
/// would reject it. Every other model keeps `voice`.
const PROMPT_VOICE_MODELS: &[&str] = &["qwen/qwen-audio-3.1-tts-next"];

fn describes_voice_in_input(model: &str) -> bool {
    PROMPT_VOICE_MODELS.contains(&model)
}

/// Build the prompt for a voice without a catalogue: the description first,
/// the spoken text quoted afterwards, both in one paragraph. The quotes are
/// what keeps the model from reading the description aloud or improvising
/// around it; a blank line between the two is not enough.
fn voice_prompt(text: &str, voice: &Voice, style: Option<&str>) -> String {
    let mut prompt = voice.name.trim().to_string();
    if let Some(style) = style.map(str::trim).filter(|style| !style.is_empty()) {
        prompt.push_str(", ");
        prompt.push_str(style);
    }
    if !prompt.ends_with(['.', '!', '?']) {
        prompt.push('.');
    }
    format!("{prompt} \"{text}\"")
}

/// Catalogless models mislabel their PCM: the header promises 24 kHz mono while
/// the body can be 48 kHz stereo. A `wav` response carries the truth, so those
/// model outputs are fetched as WAV and levelled to the rate the rest of the
/// pipeline expects.
fn to_mix_rate(wav: &[u8]) -> Result<Vec<u8>> {
    let mut child = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-f",
            "s16le",
            "-ar",
            &TTS_RATE.to_string(),
            "-ac",
            "1",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("ffmpeg startet nicht")?;
    let mut stdin = child.stdin.take().context("ffmpeg stdin fehlt")?;
    let wav = wav.to_vec();
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &wav));
    let output = child.wait_with_output()?;
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("ffmpeg-Schreiber abgebrochen"))??;
    if !output.status.success() {
        bail!("ffmpeg kann die WAV-Antwort nicht lesen");
    }
    Ok(output.stdout)
}

fn openrouter(text: &str, voice: &Voice, style: Option<&str>, config: &Config) -> Result<Vec<u8>> {
    let key = config
        .api_key
        .as_ref()
        .context("OPENROUTER_API_KEY ist nicht gesetzt")?;
    let prompt_voice = describes_voice_in_input(&voice.model);
    let input = if prompt_voice {
        voice_prompt(text, voice, style)
    } else {
        text.to_string()
    };
    let mut body = serde_json::json!({
        "model": voice.model,
        "input": input,
        "response_format": if prompt_voice { "wav" } else { "pcm" },
    });
    if !prompt_voice {
        body["voice"] = serde_json::Value::String(voice.name.clone());
    }
    // With a prompt voice the style already sits in the description, and the
    // model does not advertise `instructions`.
    if let Some(style) = style.filter(|_| !prompt_voice) {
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
                    return if prompt_voice {
                        to_mix_rate(&bytes)
                    } else {
                        Ok(bytes.to_vec())
                    };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(name: &str) -> Voice {
        Voice {
            id: "v".to_string(),
            provider: "openrouter".to_string(),
            model: "qwen/qwen-audio-3.1-tts-next".to_string(),
            name: name.to_string(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn prompt_models_describe_the_voice_instead_of_naming_it() {
        assert!(describes_voice_in_input("qwen/qwen-audio-3.1-tts-next"));
        assert!(!describes_voice_in_input("google/gemini-3.8-flash-tts"));
    }

    #[test]
    fn voice_prompt_quotes_the_text_behind_the_description() {
        let text = voice_prompt("Hallo.", &voice("Helle Frauenstimme, ruhiges Tempo."), None);
        assert_eq!(text, "Helle Frauenstimme, ruhiges Tempo. \"Hallo.\"");
    }

    #[test]
    fn voice_prompt_terminates_the_description_without_style() {
        let text = voice_prompt("Hallo.", &voice("Helle Frauenstimme"), None);
        assert_eq!(text, "Helle Frauenstimme. \"Hallo.\"");
    }

    #[test]
    fn voice_prompt_appends_a_style_hint() {
        let text = voice_prompt("Hallo.", &voice("Helle Frauenstimme"), Some("erzählend"));
        assert_eq!(text, "Helle Frauenstimme, erzählend. \"Hallo.\"");
    }

    #[test]
    fn unit_key_separates_prompt_and_catalog_voices() {
        let prompt = voice("n");
        let mut catalog = voice("n");
        catalog.model = "google/gemini-3.8-flash-tts".to_string();
        let prompt_key = unit_key("Hallo.", "openrouter", &prompt, None, 1.0, 0.0, "de");
        let catalog_key = unit_key("Hallo.", "openrouter", &catalog, None, 1.0, 0.0, "de");
        assert_ne!(prompt_key, catalog_key);
    }

    fn document() -> Episode {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-12-10" lang="de" seed="1">
  <show name="Test"/>
  <voices>
    <voice id="a" provider="silent" model="kein-modell" name="Stimme"/>
  </voices>
  <timeline>
    <seq>
      <speech id="s1" speaker="a">Erster Satz.</speech>
      <speech id="s2" speaker="a">Zweiter Satz.</speech>
      <speech id="s3" speaker="a">Dritter Satz.</speech>
    </seq>
  </timeline>
  <outputs>
    <output file="out.wav" container="wav" codec="pcm"/>
  </outputs>
</episode>"#;
        crate::parse::parse_episode(xml).unwrap()
    }

    fn speeches(node: &Node) -> Vec<&Speech> {
        let mut found = Vec::new();
        collect_speeches(node, &mut found);
        found
    }

    fn collect_speeches<'a>(node: &'a Node, found: &mut Vec<&'a Speech>) {
        match node {
            Node::Seq(container) | Node::Par(container) => {
                for child in &container.children {
                    collect_speeches(child, found);
                }
            }
            Node::Ad(ad) => {
                for child in &ad.children {
                    collect_speeches(child, found);
                }
            }
            Node::Speech(speech) => found.push(speech),
            _ => {}
        }
    }

    #[test]
    fn parallel_synthesis_assigns_every_unit_back_in_order() {
        let root = std::env::temp_dir().join(format!("talkmaster-tts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut episode = document();
        let config = Config {
            endpoint: String::new(),
            api_key: None,
            provider: None,
            force: false,
            jobs: 3,
        };
        let mut warnings = Vec::new();
        synthesize_all(&mut episode, &root, &config, &mut warnings).unwrap();

        let speeches = speeches(&episode.timeline);
        assert_eq!(speeches.len(), 3);
        for speech in speeches {
            assert_eq!(speech.unit_files.len(), 1);
            assert!(speech.unit_files[0].exists());
            assert!(speech.unit_durations[0] > 0.0);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn identical_text_reuses_one_request() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-12-10" lang="de" seed="1">
  <show name="Test"/>
  <voices>
    <voice id="a" provider="silent" model="kein-modell" name="Stimme"/>
  </voices>
  <timeline>
    <seq>
      <speech id="s1" speaker="a">Gleicher Satz.</speech>
      <speech id="s2" speaker="a">Gleicher Satz.</speech>
    </seq>
  </timeline>
  <outputs>
    <output file="out.wav" container="wav" codec="pcm"/>
  </outputs>
</episode>"#;
        let root = std::env::temp_dir().join(format!("talkmaster-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut episode = crate::parse::parse_episode(xml).unwrap();
        let config = Config {
            endpoint: String::new(),
            api_key: None,
            provider: None,
            force: false,
            jobs: 2,
        };
        let mut warnings = Vec::new();
        synthesize_all(&mut episode, &root, &config, &mut warnings).unwrap();

        let speeches = speeches(&episode.timeline);
        assert_eq!(speeches.len(), 2);
        assert_eq!(speeches[0].unit_files[0], speeches[1].unit_files[0]);
        assert_eq!(
            speeches[0].unit_durations[0],
            speeches[1].unit_durations[0]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
