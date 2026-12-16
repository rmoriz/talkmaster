//! Generated covers: `<artwork src="card">` and `<artwork src="auto">`.
//!
//! Both are produced after mixing, because the card shows the programme length.
//! The result is a file in the image cache, and `episode.show.artwork` points at
//! it, so encoding and video still frames need no special case.

mod card;
mod remote;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::model::{Artwork, Episode, Show};
use crate::tts;
use crate::tts::config::{Kind, Providers};

/// Produce the cover the document asks for and store its path in
/// `episode.show.artwork`. A file-backed artwork, or none at all, is left alone.
pub fn generate(
    episode: &mut Episode,
    root: &Path,
    config: &tts::Config,
    duration: f64,
    force: bool,
) -> Result<()> {
    generate_with(episode, root, config, duration, force, Path::new("ffmpeg"))
}

fn generate_with(
    episode: &mut Episode,
    root: &Path,
    config: &tts::Config,
    duration: f64,
    force: bool,
    ffmpeg: &Path,
) -> Result<()> {
    let Some(variant) = episode.show.artwork_generated() else {
        return Ok(());
    };
    let dir = images_dir(root);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("image cache is missing: {}", dir.display()))?;
    let path = match variant {
        Artwork::Card => card::generate_with(&episode.show, root, &dir, duration, force, ffmpeg)?,
        Artwork::Auto => remote::generate(&episode.show, &dir, config, force)?,
    };
    let relative = relative(root, &path)?;
    episode.show.artwork = Some(relative.to_string_lossy().replace('\\', "/"));
    Ok(())
}

/// A card is drawn locally, but it needs a readable system font.
pub fn check_card() -> Result<()> {
    card::check()
}

/// The kind behind a provider name, for `check`. An unknown name is an error:
/// a typo must not pass until the render tries to reach it.
pub fn check_provider(providers: &Providers, name: &str) -> Result<()> {
    match providers.kind(name) {
        Some(kind) => check_kind(kind, name),
        None => bail!(
            "unknown artwork provider: {name} (entries come from talkmaster.toml or --config)"
        ),
    }
}

fn check_kind(kind: Kind, name: &str) -> Result<()> {
    match kind {
        Kind::OpenAi | Kind::OpenAiCompatible | Kind::Gemini | Kind::OpenRouter => Ok(()),
        _ => bail!(
            "provider {name} ({}) cannot generate images; use openai, openai-compatible, gemini or openrouter",
            kind.as_str()
        ),
    }
}

/// The model named on the artwork. There is no default: image model names
/// change too often to pin one in the renderer.
pub fn model_label(show: &Show) -> Option<String> {
    show.artwork_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
}

fn images_dir(root: &Path) -> PathBuf {
    root.join(".talkmaster").join("cache").join("images")
}

/// Cache-relative, so no document path ever reaches ffmpeg's escaping rules.
fn relative(root: &Path, path: &Path) -> Result<PathBuf> {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .with_context(|| format!("image lies outside the document: {}", path.display()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn episode(artwork: &str) -> Episode {
        crate::parse::parse_episode(&format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-12-12" lang="de">
  <show name="Short name"><artwork src="{artwork}"/></show>
  <voices><voice id="h" provider="silent" model="m" name="n"/></voices>
  <timeline><seq><speech speaker="h">Hello.</speech></seq></timeline>
  <outputs><output file="o.wav" container="wav" codec="pcm" chapters="false" artwork="false"/></outputs>
</episode>
"#
        ))
        .unwrap()
    }

    fn config(text: &str) -> tts::Config {
        tts::Config::with_providers(
            crate::tts::config::Providers::from_toml(text, &|_| None).unwrap(),
        )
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
        episode.show.artwork_model = Some("gpt-image-2.5-flare".to_string());
        episode.show.artwork_provider = Some("openai".to_string());
        episode
    }

    fn card_font() -> card::FontIdentity {
        let path = card::find_font(&|_| None).expect("no font for the test");
        card::identity(&path).unwrap()
    }

    #[test]
    fn formats_durations_below_and_above_an_hour() {
        assert_eq!(format_duration(59.4), "0:59");
        assert_eq!(format_duration(754.0), "12:34");
        assert_eq!(format_duration(3725.0), "1:02:05");
    }

    #[test]
    fn the_model_comes_from_the_attribute() {
        let mut show = episode("auto").show;
        assert_eq!(model_label(&show), None);
        show.artwork_model = Some("  openai/gpt-image-2.6-flare  ".to_string());
        assert_eq!(
            model_label(&show),
            Some("openai/gpt-image-2.6-flare".to_string())
        );
    }

    #[test]
    fn openrouter_can_generate_images() {
        assert!(check_kind(Kind::OpenRouter, "openrouter").is_ok());
        assert!(check_kind(Kind::Silent, "silent").is_err());
    }

    #[test]
    fn cached_card_skips_the_renderer() {
        let root = dir("card-cache");
        let mut episode = episode("card");
        episode.show.name = "Title: with 'special characters' 50% \\ ok".to_string();
        let expected = images_dir(&root).join(format!(
            "{}.png",
            card::cache_key(&episode.show, "1:02:05", &card_font())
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

    #[cfg(unix)]
    #[test]
    fn force_decides_whether_the_card_renderer_runs() {
        use std::os::unix::fs::PermissionsExt;

        let root = dir("card-force");
        let script = root.join("ffmpeg");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             last=\n\
             for arg in \"$@\"; do last=$arg; done\n\
             printf '\\211PNG\\r\\n\\032\\n' > \"$last\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut episode = episode("card");
        episode.show.name = "A title with umlauts: äöü".to_string();
        let cache = images_dir(&root).join(format!(
            "{}.png",
            card::cache_key(&episode.show, "1:01", &card_font())
        ));
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();

        generate_with(&mut episode, &root, &config(""), 61.0, false, &script).unwrap();
        assert_eq!(std::fs::read(&cache).unwrap(), b"cached");

        // `generate` points the show at the cache, so ask for the card again.
        episode.show.artwork = Some("card".to_string());
        generate_with(&mut episode, &root, &config(""), 61.0, true, &script).unwrap();
        let written = std::fs::read(&cache).unwrap();
        assert!(written.starts_with(b"\x89PNG"), "no PNG from the stub");
        let ppm = cache.with_extension(format!("{}.tmp.ppm", std::process::id()));
        assert!(!ppm.exists(), "PPM left behind: {}", ppm.display());
    }

    #[test]
    fn a_file_backed_artwork_is_untouched() {
        let root = dir("file");
        let mut episode = episode("cover.png");
        generate(&mut episode, &root, &config(""), 0.0, false).unwrap();
        assert_eq!(episode.show.artwork.as_deref(), Some("cover.png"));
    }

    #[test]
    fn provider_policy_uses_the_registry() {
        let providers = crate::tts::config::Providers::from_toml(
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             [providers.copy]\nkind = \"silent\"\n",
            &|_| None,
        )
        .unwrap();
        assert!(check_provider(&providers, "local").is_ok());
        assert!(check_provider(&providers, "openai").is_ok());
        assert!(check_provider(&providers, "gemini").is_ok());
        assert!(check_provider(&providers, "openrouter").is_ok());
        let error = check_provider(&providers, "copy").unwrap_err().to_string();
        assert!(error.contains("copy"), "{error}");
        assert!(error.contains("cannot generate images"), "{error}");
        let error = check_provider(&providers, "openaii")
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown artwork provider"), "{error}");
    }

    #[test]
    fn an_unsupported_kind_never_reaches_the_network() {
        let root = dir("unsupported");
        let mut episode = auto_episode("two microphones");
        episode.show.artwork_provider = Some("silent".to_string());
        let error = generate(&mut episode, &root, &config(""), 0.0, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("silent"), "{error}");
        assert!(error.contains("cannot generate images"), "{error}");
    }

    #[test]
    fn cached_auto_cover_needs_no_key_and_no_network() {
        let root = dir("auto-cache");
        let config = config(
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n",
        );
        let mut episode = auto_episode("two microphones");
        episode.show.artwork_provider = Some("local".to_string());
        let backend = config.providers.resolve("local").unwrap();
        let expected = images_dir(&root).join(format!(
            "{}.png",
            remote::cache_key(&backend, "gpt-image-2.5-flare", "two microphones")
        ));
        assert_eq!(backend.kind, Kind::OpenAiCompatible);
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::write(&expected, b"png").unwrap();
        generate(&mut episode, &root, &config, 0.0, false).unwrap();
        assert!(episode.show.artwork.as_ref().unwrap().ends_with(".png"));
        assert_eq!(std::fs::read(expected).unwrap(), b"png");
    }
}
