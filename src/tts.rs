use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::log;
use crate::model::*;

mod apple;
pub(crate) mod config;
mod elevenlabs;
mod gemini;
mod lang;
mod openai;
pub(crate) mod request;

pub const TTS_RATE: u32 = 24_000;

pub struct Config {
    pub providers: config::Providers,
    pub provider: Option<String>,
    pub force: bool,
    pub jobs: usize,
    pub voice_guard: bool,
}

impl Config {
    pub fn load(root: &Path, config_path: Option<&Path>) -> Result<Self> {
        Ok(Self::with_providers(config::Providers::load(
            root,
            config_path,
        )?))
    }

    /// Reuse providers that were already loaded for `check` decisions, so a
    /// render reads `talkmaster.toml` once.
    pub fn with_providers(providers: config::Providers) -> Self {
        Self {
            providers,
            provider: None,
            force: false,
            jobs: std::env::var("TALKMASTER_JOBS")
                .ok()
                .and_then(|jobs| jobs.parse().ok())
                .unwrap_or(4),
            voice_guard: true,
        }
    }
}

/// One synthesis request. Everything is resolved while the timeline is still
/// borrowed immutably, so the worker threads never touch the document.
struct UnitJob {
    key: String,
    speaker: String,
    text: String,
    file: PathBuf,
    voice: Voice,
    style: Option<String>,
    speed: f64,
    pitch: f64,
    lang: String,
    backend: config::Backend,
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
        .with_context(|| format!("cache directory is missing: {}", cache.display()))?;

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
        "{} unit(s), {workers} in parallel",
        collector.jobs.len()
    ));
    apple::ensure_voices(&apple_voices_to_check(&collector.jobs))?;
    let guard = VoiceGuard::new(config.voice_guard);
    let results = execute(&collector.jobs, workers, &guard);
    let mut cursor = 0;
    assign(
        &mut episode.timeline,
        &collector.jobs,
        &results,
        &collector.spans,
        &mut cursor,
    )?;
    for (speaker, key, pitch, reference) in guard.drain() {
        warnings.push(format!(
            "voice of {speaker} drifts at {key}: {} Hz instead of {} Hz",
            pitch.round(),
            reference.round()
        ));
    }
    Ok(())
}

/// The Apple voices of units that will actually be synthesized. Cached and
/// duplicate units reuse a file that already exists, so they never need `say`
/// — and a fully cached Apple document must keep rendering on a host without
/// it. Names are deduplicated so each voice is reported once.
fn apple_voices_to_check(jobs: &[UnitJob]) -> Vec<String> {
    let mut names = Vec::new();
    for job in jobs.iter().filter(|job| {
        job.backend.kind == config::Kind::Apple && !job.cached && job.duplicate_of.is_none()
    }) {
        if !names.contains(&job.voice.name) {
            names.push(job.voice.name.clone());
        }
    }
    names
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
            .with_context(|| format!("unknown voice: {}", speech.speaker))?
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
            let note = format!("speed {speed} is clamped to 0.5..2");
            if !self.warnings.contains(&note) {
                self.warnings.push(note);
            }
        }
        if pitch != 0.0 {
            let note = "pitch is not implemented yet".to_string();
            if !self.warnings.contains(&note) {
                self.warnings.push(note);
            }
        }

        let provider = self
            .config
            .provider
            .clone()
            .unwrap_or_else(|| voice.provider.clone());
        let backend = self
            .config
            .providers
            .resolve(&provider)
            .with_context(|| format!("voice {} with provider {provider}", speech.speaker))?;
        log::trace(&format!(
            "voice {} · {} ({}) · base={} · key={} · model={} · name={} · style={} · speed={} · pitch={} · lang={}",
            speech.speaker,
            provider,
            backend.kind.as_str(),
            backend.base_url,
            backend.key.describe(),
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
                &backend,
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
                    (true, _) => "duplicate",
                    (false, true) => "cache",
                    (false, false) => "synthesize",
                }
            ));
            self.jobs.push(UnitJob {
                key,
                speaker: speech.speaker.clone(),
                text: unit.text.clone(),
                file,
                voice: voice.clone(),
                style: style.clone(),
                speed,
                pitch,
                lang: lang.clone(),
                backend: backend.clone(),
                cached,
                duplicate_of,
            });
        }
        Ok(())
    }
}

/// Drain the job list from `workers` threads. Cached units are skipped and stay
/// `None`; everything else records its own outcome.
fn execute(jobs: &[UnitJob], workers: usize, guard: &VoiceGuard) -> Vec<Mutex<Option<Result<()>>>> {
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
                    if job.duplicate_of.is_some() {
                        continue;
                    }
                    let outcome = if job.cached {
                        recheck_cached(job, guard)
                    } else {
                        synthesize_checked(job, guard)
                    };
                    if let Ok(mut slot) = results[index].lock() {
                        *slot = Some(outcome);
                    }
                }
            });
        }
    });
    results
}

fn synthesize_unit(job: &UnitJob) -> Result<()> {
    let pcm = match job.backend.kind {
        config::Kind::Silent => Ok(silent(&job.text)),
        config::Kind::Apple => apple::synthesize(&job.voice, &job.text, &job.file),
        config::Kind::OpenRouter => openrouter(
            &job.text,
            &job.voice,
            job.style.as_deref(),
            &job.lang,
            &job.backend,
        ),
        config::Kind::OpenAi | config::Kind::OpenAiCompatible => openai::synthesize(
            &job.backend,
            &job.voice,
            &job.text,
            job.style.as_deref(),
            &job.lang,
        ),
        config::Kind::Gemini => {
            gemini::synthesize(&job.backend, &job.voice, &job.text, job.style.as_deref())
        }
        config::Kind::ElevenLabs => elevenlabs::synthesize(&job.backend, &job.voice, &job.text),
    }
    .with_context(|| format!("voice {} · unit {}", job.speaker, job.key))?;
    write_wav(&job.file, &pcm)
}

/// Synthesize one unit and hold it against the pitch of the same speaker.
///
/// Speech models do not always keep the voice they were asked for: a request
/// can come back in a clearly higher register, which then sits in the middle of
/// a speaker's turn. Every unit is therefore measured, and an outlier is fetched
/// again, keeping whichever attempt is closer to what that speaker sounded like
/// so far.
fn synthesize_checked(job: &UnitJob, guard: &VoiceGuard) -> Result<()> {
    synthesize_unit(job)?;
    let mut seconds = wav_duration(&job.file)?;
    for _ in 0..DURATION_RETRIES {
        if duration_plausible(&job.text, seconds) {
            break;
        }
        log::detail(&format!(
            "unit {} · {seconds:.2}s for {} chars, fetching it again",
            job.key,
            job.text.chars().count()
        ));
        synthesize_unit(job)?;
        let again = wav_duration(&job.file)?;
        let (min, max) = duration_bounds(&job.text);
        let distance = |value: f64| {
            if value < min {
                min - value
            } else if value > max {
                value - max
            } else {
                0.0
            }
        };
        if distance(again) < distance(seconds) {
            seconds = again;
        } else {
            break;
        }
    }
    if !duration_plausible(&job.text, seconds) {
        let (min, max) = duration_bounds(&job.text);
        anyhow::bail!(
            "voice {} · unit {}: {seconds:.2}s for {} characters (expected {min:.2}s to {max:.2}s): \"{}\"",
            job.speaker,
            job.key,
            job.text.chars().count(),
            job.text.chars().take(60).collect::<String>()
        );
    }
    guard.judge(job)
}

/// A cached unit is only kept if it still matches its speaker. It was accepted
/// once, but the speaker's reference may have settled since then.
fn recheck_cached(job: &UnitJob, guard: &VoiceGuard) -> Result<()> {
    if let Ok(seconds) = wav_duration(&job.file)
        && !duration_plausible(&job.text, seconds)
    {
        log::detail(&format!(
            "unit {} · cached take is {seconds:.2}s for {} chars, fetching it again",
            job.key,
            job.text.chars().count()
        ));
        return synthesize_checked(job, guard);
    }
    if !guard.judges(job) || guard.agrees(job) {
        if let Some(pitch) = pitch_of(&job.file) {
            guard.remember(&job.speaker, pitch);
        }
        return Ok(());
    }
    log::detail(&format!(
        "unit {} sounds different, fetching it again",
        job.key
    ));
    synthesize_checked(job, guard)
}

/// Pitch bookkeeping per speaker. A reference needs a few accepted units before
/// it means anything, so the first units of a turn pass unjudged.
struct VoiceGuard {
    enabled: bool,
    pitches: Mutex<HashMap<String, Vec<f64>>>,
    outliers: Mutex<Vec<(String, String, f64, f64)>>,
}

const GUARD_TOLERANCE: f64 = 0.25;
const GUARD_MIN_REFERENCE: usize = 3;
const GUARD_RETRIES: usize = 2;
const DURATION_RETRIES: usize = 2;

impl VoiceGuard {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            pitches: Mutex::new(HashMap::new()),
            outliers: Mutex::new(Vec::new()),
        }
    }

    /// Measurement only makes sense where there is speech to measure.
    fn judges(&self, job: &UnitJob) -> bool {
        self.enabled && job.backend.kind.is_network()
    }

    fn reference(&self, speaker: &str) -> Option<f64> {
        let pitches = self.pitches.lock().ok()?;
        let values = pitches.get(speaker)?;
        if values.len() < GUARD_MIN_REFERENCE {
            return None;
        }
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        sorted.get(sorted.len() / 2).copied()
    }

    fn remember(&self, speaker: &str, pitch: f64) {
        if let Ok(mut pitches) = self.pitches.lock() {
            pitches.entry(speaker.to_string()).or_default().push(pitch);
        }
    }

    fn agrees(&self, job: &UnitJob) -> bool {
        let reference = self.reference(&job.speaker);
        let Some(pitch) = pitch_of(&job.file) else {
            return true;
        };
        match reference {
            Some(reference) => {
                log::trace(&format!(
                    "unit {} · {} Hz · reference {} Hz",
                    job.key,
                    pitch.round(),
                    reference.round()
                ));
                off(pitch, reference) <= GUARD_TOLERANCE
            }
            None => true,
        }
    }

    fn judge(&self, job: &UnitJob) -> Result<()> {
        let Some(reference) = self.reference(&job.speaker) else {
            if let Some(pitch) = pitch_of(&job.file) {
                self.remember(&job.speaker, pitch);
            }
            return Ok(());
        };
        let Some(mut best) = pitch_of(&job.file) else {
            return Ok(());
        };
        let mut best_off = off(best, reference);
        log::trace(&format!(
            "unit {} · {} Hz · reference {} Hz",
            job.key,
            best.round(),
            reference.round()
        ));
        for _ in 0..GUARD_RETRIES {
            if best_off <= GUARD_TOLERANCE {
                break;
            }
            synthesize_unit(job)?;
            let Some(pitch) = pitch_of(&job.file) else {
                break;
            };
            if off(pitch, reference) < best_off {
                best = pitch;
                best_off = off(pitch, reference);
            } else {
                break;
            }
        }
        if best_off <= GUARD_TOLERANCE {
            self.remember(&job.speaker, best);
        } else if let Ok(mut outliers) = self.outliers.lock() {
            outliers.push((job.speaker.clone(), job.key.clone(), best, reference));
            self.remember(&job.speaker, best);
        }
        Ok(())
    }

    fn drain(&self) -> Vec<(String, String, f64, f64)> {
        self.outliers
            .lock()
            .map(|mut outliers| std::mem::take(&mut *outliers))
            .unwrap_or_default()
    }
}

/// Measured pitch of a unit, kept in a sidecar file next to it. Measuring costs
/// an ffmpeg run and a few thousand correlations, and a cache hit does not
/// change the take, so it only happens once per file.
fn pitch_of(file: &Path) -> Option<f64> {
    if let Ok(text) = std::fs::read_to_string(sidecar(file))
        && let Ok(pitch) = text.trim().parse::<f64>()
        && pitch > 0.0
    {
        return Some(pitch);
    }
    let pitch = voice_pitch(file, None)?;
    let _ = std::fs::write(sidecar(file), pitch.to_string());
    Some(pitch)
}

fn sidecar(file: &Path) -> PathBuf {
    file.with_extension("pitch")
}

fn off(pitch: f64, reference: f64) -> f64 {
    (pitch - reference).abs() / reference
}

/// Median fundamental frequency of a WAV file, in Hz, over its voiced frames.
/// Reliable enough to tell registers apart; unusable for unvoiced or silent
/// material, which yields `None`.
///
/// A voice correlates about as well at twice its period as at the period
/// itself, so several lags score nearly the same. `expected` (what the speaker
/// sounded like so far) picks among them; without it the shortest lag wins.
fn voice_pitch(path: &Path, expected: Option<f64>) -> Option<f64> {
    const RATE: usize = 16_000;
    const WINDOW: usize = 640;
    const HOP: usize = 320;
    const FLOOR: i16 = 500;

    let output = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            &path.display().to_string(),
            "-f",
            "s16le",
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "pipe:1",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let samples: Vec<f64> = output
        .stdout
        .chunks_exact(2)
        .map(|pair| f64::from(i16::from_le_bytes([pair[0], pair[1]])))
        .collect();
    if samples.len() < WINDOW {
        return None;
    }

    let mut pitches = Vec::new();
    let mut start = 0;
    while start + WINDOW <= samples.len() {
        let frame = &samples[start..start + WINDOW];
        if frame.iter().any(|sample| sample.abs() >= f64::from(FLOOR)) {
            let mut scores = Vec::with_capacity(280);
            for candidate in 40..320 {
                let len = WINDOW - candidate;
                let mut dot = 0.0;
                let mut left = 0.0;
                let mut right = 0.0;
                for index in 0..len {
                    let a = frame[index];
                    let b = frame[index + candidate];
                    dot += a * b;
                    left += a * a;
                    right += b * b;
                }
                let norm = (left * right).sqrt();
                scores.push((candidate, if norm > 0.0 { dot / norm } else { 0.0 }));
            }
            let best = scores.iter().map(|(_, score)| *score).fold(0.0, f64::max);
            if best >= 0.5 {
                let pick = scores
                    .iter()
                    .filter(|(_, score)| *score >= best - 0.02 && *score >= 0.5)
                    .map(|(lag, score)| (RATE as f64 / *lag as f64, *score))
                    .min_by(|(left_pitch, _), (right_pitch, _)| match expected {
                        Some(expected) => (left_pitch - expected)
                            .abs()
                            .total_cmp(&(right_pitch - expected).abs()),
                        None => right_pitch.total_cmp(left_pitch),
                    });
                if let Some((pitch, _)) = pick {
                    pitches.push(pitch);
                }
            }
        }
        start += HOP;
    }
    if pitches.len() < 3 {
        return None;
    }
    pitches.sort_by(f64::total_cmp);
    pitches.get(pitches.len() / 2).copied()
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
                .context("timeline deviates from the synthesis")?;
            *cursor += 1;
            let mut files = Vec::with_capacity(len);
            let mut durations = Vec::with_capacity(len);
            for (offset, job) in jobs[start..start + len].iter().enumerate() {
                let source = job.duplicate_of.unwrap_or(start + offset);
                if job.duplicate_of.is_none() {
                    let outcome = results[source].lock().ok().and_then(|mut slot| slot.take());
                    match outcome {
                        Some(Ok(())) => {}
                        Some(Err(error)) => return Err(error),
                        None if !job.cached => bail!("unit without a result: {}", job.key),
                        None => {}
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
    backend: &config::Backend,
    voice: &Voice,
    style: Option<&str>,
    speed: f64,
    pitch: f64,
    lang: &str,
) -> String {
    // ElevenLabs never receives style or lang, so editing an ignored attribute
    // must not re-bill the whole document.
    let (style, lang) = if backend.kind == config::Kind::ElevenLabs {
        ("", "")
    } else {
        (style.unwrap_or(""), lang)
    };
    let mut hasher = Sha256::new();
    for part in [
        text,
        backend.kind.as_str(),
        &backend.base_url,
        &voice.model,
        &voice.name,
        style,
        lang,
        if describes_voice_in_input(&voice.model) {
            "prompt-wav"
        } else {
            "catalog-pcm"
        },
        // Bumped when the request body changes meaning: the language hint is
        // part of every request now, so older takes are not equivalent.
        "lang-hint-1",
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hasher.update(speed.to_be_bytes());
    hasher.update(pitch.to_be_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..12])
}

/// The speaking time a unit's text can plausibly take.
///
/// Speech runs between roughly 25 and 8 characters per second; anything far
/// outside that range is a truncated take, an empty one, or a model that
/// answered something else entirely. The bounds are deliberately wide so that
/// a fast or slow voice still passes.
fn duration_bounds(text: &str) -> (f64, f64) {
    let chars = text.chars().filter(|c| !c.is_whitespace()).count().max(1) as f64;
    ((chars * 0.045).max(0.25), (chars * 0.40).max(3.0))
}

fn duration_plausible(text: &str, seconds: f64) -> bool {
    let (min, max) = duration_bounds(text);
    seconds >= min && seconds <= max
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
pub(crate) fn to_mix_rate(wav: &[u8]) -> Result<Vec<u8>> {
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
        .context("ffmpeg does not start")?;
    let mut stdin = child.stdin.take().context("ffmpeg stdin is missing")?;
    let wav = wav.to_vec();
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &wav));
    let output = child.wait_with_output()?;
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("ffmpeg writer aborted"))??;
    if !output.status.success() {
        bail!("ffmpeg cannot read the WAV response");
    }
    Ok(output.stdout)
}

fn openrouter(
    text: &str,
    voice: &Voice,
    style: Option<&str>,
    lang: &str,
    backend: &config::Backend,
) -> Result<Vec<u8>> {
    let body = openrouter_body(text, voice, style, lang);
    let prompt_voice = describes_voice_in_input(&voice.model);
    let endpoint = backend.endpoint(&voice.model);
    let bytes = request::send(
        &endpoint,
        backend.auth_header()?,
        request::OPENROUTER_HEADERS,
        &body,
        request::SPEECH,
    )?;
    if prompt_voice {
        to_mix_rate(&bytes)
    } else {
        Ok(bytes)
    }
}

/// The OpenRouter `/audio/speech` body. Prompt-style voices get their
/// description inside `input`; every other voice keeps `voice` and gets the
/// style, the language directive and the language tag as fields.
pub fn openrouter_body(
    text: &str,
    voice: &Voice,
    style: Option<&str>,
    lang: &str,
) -> serde_json::Value {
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
    if prompt_voice {
        return body;
    }
    body["voice"] = serde_json::Value::String(voice.name.clone());
    if let Some(instructions) = lang::instructions(style, lang) {
        body["instructions"] = serde_json::Value::String(instructions);
    }
    if let Some(primary) = lang.split(['-', '_']).next().filter(|tag| !tag.is_empty()) {
        body["language"] = serde_json::Value::String(primary.to_string());
    }
    body
}

fn write_wav(path: &Path, pcm: &[u8]) -> Result<()> {
    let _ = std::fs::remove_file(sidecar(path));
    let mut file =
        std::fs::File::create(path).with_context(|| format!("cannot write: {}", path.display()))?;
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
    let bytes =
        std::fs::read(path).with_context(|| format!("WAV is missing: {}", path.display()))?;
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
        let text = voice_prompt("Hello.", &voice("Bright female voice, calm pace."), None);
        assert_eq!(text, "Bright female voice, calm pace. \"Hello.\"");
    }

    #[test]
    fn voice_prompt_terminates_the_description_without_style() {
        let text = voice_prompt("Hello.", &voice("Bright female voice"), None);
        assert_eq!(text, "Bright female voice. \"Hello.\"");
    }

    #[test]
    fn voice_prompt_appends_a_style_hint() {
        let text = voice_prompt("Hello.", &voice("Bright female voice"), Some("narrating"));
        assert_eq!(text, "Bright female voice, narrating. \"Hello.\"");
    }

    /// The register tests need ffmpeg to make a tone. Without it they skip
    /// rather than fail, so a bare Rust toolchain is enough to run the suite.
    fn have_ffmpeg() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn tone(path: &Path, frequency: u32) {
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency={frequency}:duration=1.5"),
                "-ar",
                "24000",
                &path.display().to_string(),
            ])
            .status()
            .expect("ffmpeg");
        assert!(status.success());
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("talkmaster-pitch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn measures_the_register_of_a_tone() {
        if !have_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let deep = temp("deep.wav");
        let high = temp("high.wav");
        tone(&deep, 110);
        tone(&high, 210);
        let deep_pitch = voice_pitch(&deep, None).unwrap();
        let high_pitch = voice_pitch(&high, None).unwrap();
        assert!((deep_pitch - 110.0).abs() < 8.0, "{deep_pitch}");
        assert!((high_pitch - 210.0).abs() < 12.0, "{high_pitch}");
    }

    #[test]
    fn an_expected_register_picks_between_equal_peaks() {
        if !have_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let tone_path = temp("octave.wav");
        tone(&tone_path, 110);
        let low = voice_pitch(&tone_path, Some(55.0)).unwrap();
        let high = voice_pitch(&tone_path, Some(110.0)).unwrap();
        assert!((low - 55.0).abs() < 4.0, "{low}");
        assert!((high - 110.0).abs() < 8.0, "{high}");
    }

    #[test]
    fn deviation_is_relative_to_the_reference() {
        assert!((off(125.0, 100.0) - 0.25).abs() < 1e-9);
        assert!((off(75.0, 100.0) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn a_reference_needs_three_units_before_it_judges() {
        let guard = VoiceGuard::new(true);
        assert!(guard.reference("host").is_none());
        for pitch in [120.0, 124.0] {
            guard.remember("host", pitch);
        }
        assert!(guard.reference("host").is_none());
        guard.remember("host", 128.0);
        assert_eq!(guard.reference("host"), Some(124.0));
    }

    fn backend(name: &str, kind: config::Kind, base_url: &str) -> config::Backend {
        config::Backend {
            kind,
            name: name.to_string(),
            base_url: base_url.to_string(),
            key: config::ApiKey::None,
        }
    }

    #[test]
    fn unit_key_separates_prompt_and_catalog_voices() {
        let backend = backend(
            "openrouter",
            config::Kind::OpenRouter,
            "https://openrouter.ai/api/v1",
        );
        let prompt = voice("n");
        let mut catalog = voice("n");
        catalog.model = "google/gemini-3.8-flash-tts".to_string();
        let prompt_key = unit_key("Hello.", &backend, &prompt, None, 1.0, 0.0, "de");
        let catalog_key = unit_key("Hello.", &backend, &catalog, None, 1.0, 0.0, "de");
        assert_ne!(prompt_key, catalog_key);
    }

    #[test]
    fn aliases_to_one_endpoint_share_a_key() {
        let first = backend(
            "a",
            config::Kind::OpenAiCompatible,
            "http://127.0.0.1:9000/v1",
        );
        let second = backend(
            "b",
            config::Kind::OpenAiCompatible,
            "http://127.0.0.1:9000/v1",
        );
        let mut first_voice = voice("n");
        first_voice.provider = "studio-a".to_string();
        let mut second_voice = voice("n");
        second_voice.provider = "studio-b".to_string();
        assert_eq!(
            unit_key("Hello.", &first, &first_voice, None, 1.0, 0.0, "de"),
            unit_key("Hello.", &second, &second_voice, None, 1.0, 0.0, "de")
        );
    }

    #[test]
    fn different_bases_get_different_keys() {
        let here = backend("a", config::Kind::OpenAi, "http://127.0.0.1:9000/v1");
        let there = backend("a", config::Kind::OpenAi, "http://127.0.0.1:9100/v1");
        let spoken = voice("n");
        assert_ne!(
            unit_key("Hello.", &here, &spoken, None, 1.0, 0.0, "de"),
            unit_key("Hello.", &there, &spoken, None, 1.0, 0.0, "de")
        );
    }

    fn document() -> Episode {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-12-10" lang="de" seed="1">
  <show name="Test"/>
  <voices>
    <voice id="a" provider="silent" model="no-model" name="Voice"/>
  </voices>
  <timeline>
    <seq>
      <speech id="s1" speaker="a">First sentence.</speech>
      <speech id="s2" speaker="a">Second sentence.</speech>
      <speech id="s3" speaker="a">Third sentence.</speech>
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
            providers: config::Providers::default(),
            provider: None,
            force: false,
            jobs: 3,
            voice_guard: true,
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
    <voice id="a" provider="silent" model="no-model" name="Voice"/>
  </voices>
  <timeline>
    <seq>
      <speech id="s1" speaker="a">Same sentence.</speech>
      <speech id="s2" speaker="a">Same sentence.</speech>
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
            providers: config::Providers::default(),
            provider: None,
            force: false,
            jobs: 2,
            voice_guard: true,
        };
        let mut warnings = Vec::new();
        synthesize_all(&mut episode, &root, &config, &mut warnings).unwrap();

        let speeches = speeches(&episode.timeline);
        assert_eq!(speeches.len(), 2);
        assert_eq!(speeches[0].unit_files[0], speeches[1].unit_files[0]);
        assert_eq!(speeches[0].unit_durations[0], speeches[1].unit_durations[0]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn apple_units_do_not_share_keys_with_other_kinds() {
        let apple = backend("apple", config::Kind::Apple, "");
        let silent = backend("silent", config::Kind::Silent, "");
        let spoken = voice("Anna");
        assert_ne!(
            unit_key("Hello.", &apple, &spoken, None, 1.0, 0.0, "de"),
            unit_key("Hello.", &silent, &spoken, None, 1.0, 0.0, "de")
        );
    }

    #[test]
    fn different_apple_voices_get_different_keys() {
        let apple = backend("apple", config::Kind::Apple, "");
        assert_ne!(
            unit_key("Hello.", &apple, &voice("Anna"), None, 1.0, 0.0, "de"),
            unit_key(
                "Hello.",
                &apple,
                &voice("Anna (Premium)"),
                None,
                1.0,
                0.0,
                "de"
            )
        );
    }

    #[test]
    fn elevenlabs_keys_ignore_style_and_language() {
        let eleven = backend(
            "elevenlabs",
            config::Kind::ElevenLabs,
            "https://api.elevenlabs.io/v1",
        );
        let spoken = voice("JBFqnCBsd6RMkjVDRZzb");
        assert_eq!(
            unit_key("Hello.", &eleven, &spoken, None, 1.0, 0.0, "de"),
            unit_key(
                "Hello.",
                &eleven,
                &spoken,
                Some("whispering"),
                1.0,
                0.0,
                "en"
            )
        );
    }

    fn apple_job(
        kind: config::Kind,
        name: &str,
        cached: bool,
        duplicate_of: Option<usize>,
    ) -> UnitJob {
        UnitJob {
            key: name.to_string(),
            speaker: "a".to_string(),
            text: "Hello.".to_string(),
            file: std::path::PathBuf::from("/nonexistent"),
            voice: voice(name),
            style: None,
            speed: 1.0,
            pitch: 0.0,
            lang: "de".to_string(),
            backend: backend("apple", kind, ""),
            cached,
            duplicate_of,
        }
    }

    #[test]
    fn only_uncached_unique_apple_voices_are_checked() {
        let jobs = vec![
            apple_job(config::Kind::Apple, "Anna (Premium)", false, None),
            apple_job(config::Kind::Apple, "Anna (Premium)", false, Some(0)),
            apple_job(config::Kind::Apple, "Petra (Premium)", true, None),
            apple_job(config::Kind::Silent, "Voice", false, None),
            apple_job(config::Kind::OpenAi, "marin", false, None),
        ];
        assert_eq!(
            apple_voices_to_check(&jobs),
            vec!["Anna (Premium)".to_string()]
        );
    }

    #[test]
    fn cached_and_duplicate_apple_units_are_not_checked() {
        let jobs = vec![
            apple_job(config::Kind::Apple, "Anna (Premium)", true, None),
            apple_job(config::Kind::Apple, "Petra (Premium)", false, Some(0)),
        ];
        assert!(apple_voices_to_check(&jobs).is_empty());
    }

    #[test]
    fn openrouter_body_carries_language_and_instructions() {
        let voice = Voice {
            id: "v".to_string(),
            provider: "openrouter".to_string(),
            model: "google/gemini-3.8-flash-tts".to_string(),
            name: "Umbriel".to_string(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        };
        let body = openrouter_body("Rathaus-Umschau.", &voice, Some("warm"), "de-DE");
        assert_eq!(body["language"], "de");
        assert_eq!(body["instructions"], "warm Sprich Deutsch.");
        assert_eq!(body["voice"], "Umbriel");
        assert_eq!(body["response_format"], "pcm");
    }

    #[test]
    fn prompt_voice_bodies_keep_the_description_and_skip_the_language_fields() {
        let voice = voice("Bright female voice");
        let body = openrouter_body("Hello.", &voice, Some("narrating"), "en-GB");
        assert_eq!(body["input"], "Bright female voice, narrating. \"Hello.\"");
        assert_eq!(body["response_format"], "wav");
        assert!(body.get("language").is_none());
        assert!(body.get("instructions").is_none());
        assert!(body.get("voice").is_none());
    }

    #[test]
    fn a_clip_much_shorter_than_its_text_is_implausible() {
        let text = "Rathaus-Umschau.";
        assert!(
            !duration_plausible(text, 0.70),
            "an English filler for 16 chars"
        );
        assert!(duration_plausible(text, 1.60));
        assert!(!duration_plausible(text, 9.00));
        assert!(duration_plausible("Ja.", 0.40));
        assert!(!duration_plausible("Ja.", 0.05));
    }
}
