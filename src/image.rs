//! Generated covers: `<artwork src="card">` and `<artwork src="auto">`.
//!
//! Both are produced after mixing, because the card shows the programme length.
//! The result is a file in the image cache, and `episode.show.artwork` points at
//! it, so encoding and video still frames need no special case.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::log;
use crate::model::{Artwork, Episode, Show};
use crate::tts;
use crate::tts::config::{Backend, Kind};
use crate::tts::request;

const CARD_SIZE: u32 = 1400;
const CARD_COLOR: &str = "#111111";
const CARD_HINT: &str = "podml.org · talkmaster.org";
const DEFAULT_PROVIDER: &str = "openai";
const OPENAI_MODEL: &str = "gpt-image-2.5-flare";
const GEMINI_MODEL: &str = "gemini-nano-banana-3";
const GEMINI_REVISION: &str = "2026-05-20";

/// Produce the cover the document asks for and store its path in
/// `episode.show.artwork`. A file-backed artwork, or none at all, is left alone.
pub fn generate(
    episode: &mut Episode,
    root: &Path,
    config: &tts::Config,
    duration: f64,
    force: bool,
) -> Result<()> {
    let Some(variant) = episode.show.artwork_generated() else {
        return Ok(());
    };
    let dir = images_dir(root);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Bild-Cache fehlt: {}", dir.display()))?;
    let path = match variant {
        Artwork::Card => generate_card(&episode.show, root, &dir, duration, force)?,
        Artwork::Auto => generate_auto(&episode.show, &dir, config, force)?,
    };
    let relative = relative(root, &path)?;
    episode.show.artwork = Some(relative.to_string_lossy().replace('\\', "/"));
    Ok(())
}

fn images_dir(root: &Path) -> PathBuf {
    root.join(".talkmaster").join("cache").join("images")
}

fn generate_card(
    show: &Show,
    root: &Path,
    dir: &Path,
    duration: f64,
    force: bool,
) -> Result<PathBuf> {
    let color = show
        .artwork_color
        .as_deref()
        .map(str::trim)
        .filter(|color| !color.is_empty())
        .unwrap_or(CARD_COLOR);
    let length = format_duration(duration);
    let key = key(&[
        Artwork::Card.as_str(),
        &show.name,
        &length,
        color,
        CARD_HINT,
    ]);
    let path = dir.join(format!("{key}.png"));
    if path.exists() && !force {
        log::detail(&format!("Bildkarte aus Cache · {key}"));
        return Ok(path);
    }
    log::detail(&format!(
        "Bildkarte · {} · {length} · {color} · {key}",
        show.name
    ));
    render_card(root, &path, &key, &show.name, &length, color)?;
    Ok(path)
}

fn render_card(
    root: &Path,
    path: &Path,
    key: &str,
    title: &str,
    duration: &str,
    color: &str,
) -> Result<()> {
    // ffmpeg writes the frame itself; a failed run must not leave a half image
    // behind under the cache name.
    let partial = path.with_extension("tmp.png");
    let _ = std::fs::remove_file(&partial);
    let title_file = path.with_extension("title.txt");
    std::fs::write(&title_file, drawtext_file(title)).with_context(|| {
        format!(
            "Bildkarte: Titelkarte nicht schreibbar: {}",
            title_file.display()
        )
    })?;
    let args = card_args(
        &relative(root, &partial)?,
        &relative(root, &title_file)?,
        title,
        duration,
        color,
    );
    log::trace(&format!("ffmpeg {}", args.join(" ")));
    let output = Command::new("ffmpeg")
        .current_dir(root)
        .args(&args)
        .output()
        .map_err(|error| {
            let _ = std::fs::remove_file(&title_file);
            anyhow::Error::new(error).context("Bildkarte: ffmpeg nicht ausführbar")
        })?;
    let _ = std::fs::remove_file(&title_file);
    if !output.status.success() {
        let _ = std::fs::remove_file(&partial);
        bail!(
            "Bildkarte scheitert (ffmpeg): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    std::fs::rename(&partial, path).with_context(|| format!("Bildkarte {key} nicht ablegbar"))?;
    Ok(())
}

/// Cache-relative, so no document path ever reaches ffmpeg's escaping rules.
fn relative(root: &Path, path: &Path) -> Result<PathBuf> {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .with_context(|| format!("Bild liegt außerhalb des Dokuments: {}", path.display()))
}

/// The ffmpeg call for a card, without the binary name. A pure function so the
/// argument shape can be checked without running ffmpeg.
pub fn card_args(
    target: &Path,
    title_file: &Path,
    title: &str,
    duration: &str,
    color: &str,
) -> Vec<String> {
    let background = match color.trim().strip_prefix('#') {
        Some(hex) => format!("0x{hex}"),
        None => color.trim().to_string(),
    };
    let filter = format!(
        "drawtext=textfile={}:font=Sans:fontcolor=white:fontsize={}:x=(w-text_w)/2:y=(h/2)-text_h-60,\
         drawtext=text={}:font=Sans:fontcolor=white:fontsize=72:x=(w-text_w)/2:y=(h/2)+20,\
         drawtext=text={}:font=Sans:fontcolor=0xBBBBBB:fontsize=40:x=(w-text_w)/2:y=h-110",
        title_file.display(),
        title_font_size(title),
        inline(duration),
        inline(CARD_HINT),
    );
    vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!("color=c={background}:s={CARD_SIZE}x{CARD_SIZE}:d=1"),
        "-vf".to_string(),
        filter,
        "-frames:v".to_string(),
        "1".to_string(),
        target.display().to_string(),
    ]
}

/// Long names get a smaller size instead of being wrapped: one fixed layout
/// with a knob for the colour only.
fn title_font_size(title: &str) -> u32 {
    let chars = title.chars().count().max(1) as f64;
    let estimated = (CARD_SIZE as f64 * 0.85 / (chars * 0.55)) as u32;
    estimated.clamp(48, 120)
}

/// Text for a drawtext text file. ffmpeg reads the file raw, so only drawtext's
/// own `%{...}` expansion and backslash swallowing need escaping; quotes and
/// colons are safe there, unlike inline filter arguments.
pub fn drawtext_file(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '%' => escaped.push_str("\\%"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// One of our own strings (a duration or the fixed hint) as an inline drawtext
/// argument. The single quotes stop the filtergraph at the comma, and `\:`
/// survives it to the option parser, which would otherwise split on the colon.
fn inline(text: &str) -> String {
    format!("'{}'", text.replace(':', "\\:"))
}

fn generate_auto(show: &Show, dir: &Path, config: &tts::Config, force: bool) -> Result<PathBuf> {
    let prompt = show
        .artwork_prompt
        .as_deref()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .context("artwork src=\"auto\" braucht ein prompt")?;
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
    let key = key(&[
        Artwork::Auto.as_str(),
        backend.kind.as_str(),
        &backend.base_url,
        &model,
        prompt,
    ]);
    let path = dir.join(format!("{key}.png"));
    if path.exists() && !force {
        log::detail(&format!("Bild aus Cache · {key}"));
        return Ok(path);
    }
    log::detail(&format!(
        "Bild · {} · {model} · {} chars · {key}",
        backend.name,
        prompt.chars().count()
    ));
    let bytes = fetch(&backend, &model, prompt)
        .with_context(|| format!("Bild von {} mit {model}", backend.name))?;
    write_image(&path, &bytes)?;
    Ok(path)
}

/// A kind that cannot produce images is named at `check` time when it is a
/// built-in; a `talkmaster.toml` entry is only resolved at render time.
pub fn check_provider(name: &str) -> Result<()> {
    match Kind::parse(name) {
        Some(kind) => check_kind(kind, name),
        None => Ok(()),
    }
}

fn check_kind(kind: Kind, name: &str) -> Result<()> {
    match kind {
        Kind::OpenAi | Kind::OpenAiCompatible | Kind::Gemini => Ok(()),
        _ => bail!(
            "Anbieter {name} ({}) kann keine Bilder erzeugen; möglich sind openai, openai-compatible und gemini",
            kind.as_str()
        ),
    }
}

fn default_model(kind: Kind) -> &'static str {
    match kind {
        Kind::Gemini => GEMINI_MODEL,
        _ => OPENAI_MODEL,
    }
}

/// The model an `auto` cover would use, from the attributes alone. `bom` has no
/// provider registry, so only the built-in `gemini` name selects the Gemini
/// default; every other name is assumed to follow the OpenAI shape.
pub fn model_label(show: &Show) -> String {
    if let Some(model) = show
        .artwork_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        return model.to_string();
    }
    match show
        .artwork_provider
        .as_deref()
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
    {
        Some("gemini") => GEMINI_MODEL.to_string(),
        _ => OPENAI_MODEL.to_string(),
    }
}

fn fetch(backend: &Backend, model: &str, prompt: &str) -> Result<Vec<u8>> {
    let auth = backend.auth_header()?;
    match backend.kind {
        Kind::Gemini => {
            let endpoint = format!("{}/interactions", backend.base_url);
            let response = request::send(
                &endpoint,
                auth,
                &[("Api-Revision", GEMINI_REVISION)],
                &body_gemini(model, prompt),
                request::IMAGE,
            )?;
            gemini_image(&response)
        }
        _ => {
            let endpoint = format!("{}/images/generations", backend.base_url);
            let response = request::send(
                &endpoint,
                auth,
                &[],
                &body_openai(model, prompt),
                request::IMAGE,
            )?;
            openai_image(&response)
        }
    }
}

pub fn body_openai(model: &str, prompt: &str) -> Value {
    json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": "1024x1024",
        "response_format": "b64_json",
    })
}

pub fn body_gemini(model: &str, prompt: &str) -> Value {
    json!({
        "model": model,
        "input": [{"type": "text", "text": prompt}],
        "response_format": {"type": "image", "aspect_ratio": "1:1", "image_size": "2K"},
    })
}

pub fn openai_image(response: &[u8]) -> Result<Vec<u8>> {
    let json: Value = serde_json::from_slice(response).context("OpenAI-Antwort ist kein JSON")?;
    let data = json
        .pointer("/data/0/b64_json")
        .and_then(Value::as_str)
        .context("OpenAI-Antwort ohne Bilddaten")?;
    decode(data, "OpenAI")
}

pub fn gemini_image(response: &[u8]) -> Result<Vec<u8>> {
    let json: Value = serde_json::from_slice(response).context("Gemini-Antwort ist kein JSON")?;
    let data = gemini_data(&json).context("Gemini-Antwort ohne Bild")?;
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
        .with_context(|| format!("{name}-Bild ist kein Base64"))?;
    if bytes.is_empty() {
        bail!("{name}-Antwort ohne Bilddaten");
    }
    Ok(bytes)
}

/// A cache key over everything that shapes the image.
fn key(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hex::encode(&hasher.finalize()[..8])
}

/// `M:SS` below an hour, `H:MM:SS` above it.
pub fn format_duration(seconds: f64) -> String {
    let total = seconds.round().max(0.0) as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn write_image(path: &Path, bytes: &[u8]) -> Result<()> {
    let partial = path.with_extension("tmp.png");
    std::fs::write(&partial, bytes)
        .with_context(|| format!("kann Bild nicht schreiben: {}", partial.display()))?;
    std::fs::rename(&partial, path)
        .with_context(|| format!("kann Bild nicht ablegen: {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn have_ffmpeg() -> bool {
        Command::new("ffmpeg")
            .args(["-hide_banner", "-filters"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("drawtext")
            })
    }

    fn episode(artwork: &str) -> Episode {
        crate::parse::parse_episode(&format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-12-12" lang="de">
  <show name="Kurzer Name"><artwork src="{artwork}"/></show>
  <voices><voice id="h" provider="silent" model="m" name="n"/></voices>
  <timeline><seq><speech speaker="h">Hallo.</speech></seq></timeline>
  <outputs><output file="o.wav" container="wav" codec="pcm" chapters="false" artwork="false"/></outputs>
</episode>
"#
        ))
        .unwrap()
    }

    fn config(text: &str) -> tts::Config {
        tts::Config {
            providers: crate::tts::config::Providers::from_toml(text, &|_| None).unwrap(),
            provider: None,
            force: false,
            jobs: 1,
            voice_guard: true,
        }
    }

    fn dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("talkmaster-image-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn auto_episode(prompt: &str) -> Episode {
        let mut episode = episode("auto");
        episode.show.artwork_prompt = Some(prompt.to_string());
        episode
    }

    #[test]
    fn formats_durations_below_and_above_an_hour() {
        assert_eq!(format_duration(59.4), "0:59");
        assert_eq!(format_duration(754.0), "12:34");
        assert_eq!(format_duration(3725.0), "1:02:05");
    }

    #[test]
    fn card_key_covers_title_length_colour_and_hint() {
        let here = key(&["card", "Titel", "1:00", "#111111", CARD_HINT]);
        assert_eq!(here, key(&["card", "Titel", "1:00", "#111111", CARD_HINT]));
        assert_ne!(
            here,
            key(&["card", "Anderer", "1:00", "#111111", CARD_HINT])
        );
        assert_ne!(here, key(&["card", "Titel", "2:00", "#111111", CARD_HINT]));
        assert_ne!(here, key(&["card", "Titel", "1:00", "#222222", CARD_HINT]));
        assert_ne!(here, key(&["card", "Titel", "1:00", "#111111", "hint"]));
        assert_ne!(here, key(&["auto", "Titel", "1:00", "#111111", CARD_HINT]));
        assert_eq!(here.len(), 16);
    }

    #[test]
    fn auto_key_covers_kind_base_model_and_prompt() {
        let here = key(&["auto", "openai", "https://api.openai.com/v1", "m", "p"]);
        assert_ne!(
            here,
            key(&["auto", "gemini", "https://api.openai.com/v1", "m", "p"])
        );
        assert_ne!(
            here,
            key(&["auto", "openai", "https://other.example/v1", "m", "p"])
        );
        assert_ne!(
            here,
            key(&["auto", "openai", "https://api.openai.com/v1", "n", "p"])
        );
        assert_ne!(
            here,
            key(&["auto", "openai", "https://api.openai.com/v1", "m", "q"])
        );
        assert_ne!(
            here,
            key(&["card", "openai", "https://api.openai.com/v1", "m", "p"])
        );
    }

    #[test]
    fn drawtext_file_escapes_expansion_but_keeps_quotes_and_colons() {
        assert_eq!(drawtext_file("it's"), "it's");
        assert_eq!(drawtext_file("a:b"), "a:b");
        assert_eq!(drawtext_file(r"a\b"), r"a\\b");
        assert_eq!(drawtext_file("50%"), r"50\%");
        assert_eq!(inline("12:34"), r"'12\:34'");
        assert_eq!(inline(CARD_HINT), "'podml.org · talkmaster.org'");
    }

    #[test]
    fn card_args_paint_a_square_and_centre_three_lines() {
        let args = card_args(
            Path::new(".talkmaster/cache/images/x.png"),
            Path::new(".talkmaster/cache/images/x.title.txt"),
            "Titel",
            "12:34",
            "#1d2a35",
        );
        assert_eq!(args[args.len() - 1], ".talkmaster/cache/images/x.png");
        assert_eq!(
            args[args.iter().position(|a| a == "-frames:v").unwrap() + 1],
            "1"
        );
        let input = &args[args.iter().position(|a| a == "-i").unwrap() + 1];
        assert_eq!(input, "color=c=0x1d2a35:s=1400x1400:d=1");
        let filter = &args[args.iter().position(|a| a == "-vf").unwrap() + 1];
        assert!(
            filter.contains("textfile=.talkmaster/cache/images/x.title.txt"),
            "{filter}"
        );
        assert!(filter.contains(r"text='12\:34'"), "{filter}");
        assert!(
            filter.contains("text='podml.org · talkmaster.org'"),
            "{filter}"
        );
        assert_eq!(filter.matches("x=(w-text_w)/2").count(), 3);
    }

    #[test]
    fn long_titles_get_a_smaller_size() {
        assert_eq!(title_font_size("Kurz"), 120);
        assert_eq!(title_font_size(&"x".repeat(60)), 48);
        assert!(title_font_size(&"x".repeat(30)) < title_font_size("Kurz"));
    }

    #[test]
    fn openai_body_asks_for_one_square_base64_image() {
        let body = body_openai("gpt-image-2.5-flare", "zwei Mikrofone");
        assert_eq!(body["model"], "gpt-image-2.5-flare");
        assert_eq!(body["prompt"], "zwei Mikrofone");
        assert_eq!(body["n"], 1);
        assert_eq!(body["size"], "1024x1024");
        assert_eq!(body["response_format"], "b64_json");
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
                .contains("ohne Bilddaten")
        );
        let empty = br#"{"data":[{"b64_json":""}]}"#;
        assert!(openai_image(empty).is_err());
    }

    #[test]
    fn gemini_body_asks_for_a_square_image() {
        let body = body_gemini("gemini-nano-banana-3", "zwei Mikrofone");
        assert_eq!(body["model"], "gemini-nano-banana-3");
        assert_eq!(body["input"][0]["type"], "text");
        assert_eq!(body["input"][0]["text"], "zwei Mikrofone");
        assert_eq!(body["response_format"]["type"], "image");
        assert_eq!(body["response_format"]["aspect_ratio"], "1:1");
        assert_eq!(body["response_format"]["image_size"], "2K");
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
                .contains("ohne Bild")
        );
    }

    #[test]
    fn cached_card_needs_no_ffmpeg() {
        let root = dir("card-cache");
        let mut episode = episode("card");
        episode.show.name = "Titel: mit 'Sonderzeichen' 50% \\ ok".to_string();
        let expected = images_dir(&root).join(format!(
            "{}.png",
            key(&[
                "card",
                "Titel: mit 'Sonderzeichen' 50% \\ ok",
                "1:02:05",
                CARD_COLOR,
                CARD_HINT,
            ])
        ));
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::write(&expected, b"card").unwrap();
        generate(&mut episode, &root, &config(""), 3725.0, false).unwrap();
        assert_eq!(
            episode.show.artwork.as_deref(),
            Some(expected.strip_prefix(&root).unwrap().to_str().unwrap())
        );
        assert_eq!(std::fs::read(expected).unwrap(), b"card");
    }

    #[test]
    fn force_regenerates_a_card_through_ffmpeg() {
        if !have_ffmpeg() {
            eprintln!("übersprungen: kein ffmpeg");
            return;
        }
        let root = dir("card-render");
        let mut episode = episode("card");
        episode.show.name = "Interview: 'talk' 100% \\ fertig".to_string();
        episode.show.artwork_color = Some("#1d2a35".to_string());
        generate(&mut episode, &root, &config(""), 61.0, false).unwrap();
        let path = root.join(episode.show.artwork.as_ref().unwrap());
        let first = std::fs::read(&path).unwrap();
        assert!(first.starts_with(b"\x89PNG"), "keine PNG-Datei");
        generate(&mut episode, &root, &config(""), 61.0, false).unwrap();
        generate(&mut episode, &root, &config(""), 61.0, true).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn cached_auto_cover_needs_no_key_and_no_network() {
        let root = dir("auto-cache");
        let config = config(
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n",
        );
        let mut episode = auto_episode("zwei Mikrofone");
        episode.show.artwork_provider = Some("local".to_string());
        let backend = config.providers.resolve("local").unwrap();
        let expected = images_dir(&root).join(format!(
            "{}.png",
            key(&[
                "auto",
                "openai-compatible",
                "http://127.0.0.1:9/v1",
                "gpt-image-2.5-flare",
                "zwei Mikrofone"
            ])
        ));
        assert_eq!(backend.kind, Kind::OpenAiCompatible);
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::write(&expected, b"png").unwrap();
        generate(&mut episode, &root, &config, 0.0, false).unwrap();
        assert!(episode.show.artwork.as_ref().unwrap().ends_with(".png"));
        assert_eq!(std::fs::read(expected).unwrap(), b"png");
    }

    #[test]
    fn a_file_backed_artwork_is_untouched() {
        let root = dir("file");
        let mut episode = episode("cover.png");
        generate(&mut episode, &root, &config(""), 0.0, false).unwrap();
        assert_eq!(episode.show.artwork.as_deref(), Some("cover.png"));
    }

    #[test]
    fn kinds_without_image_support_are_named() {
        let error = check_provider("silent").unwrap_err().to_string();
        assert!(error.contains("silent"), "{error}");
        assert!(error.contains("keine Bilder"), "{error}");
        assert!(check_provider("openrouter").is_err());
        assert!(check_provider("openai").is_ok());
        assert!(check_provider("gemini").is_ok());
        assert!(check_provider("mein-eintrag").is_ok());
    }

    #[test]
    fn an_unsupported_kind_never_reaches_the_network() {
        let root = dir("unsupported");
        let mut episode = auto_episode("zwei Mikrofone");
        episode.show.artwork_provider = Some("silent".to_string());
        let error = generate(&mut episode, &root, &config(""), 0.0, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("silent"), "{error}");
        assert!(error.contains("keine Bilder"), "{error}");
    }
}
