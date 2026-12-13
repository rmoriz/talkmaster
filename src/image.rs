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

pub const DEFAULT_PROVIDER: &str = "openai";
pub const OPENAI_MODEL: &str = "gpt-image-2.5-flare";
pub const GEMINI_MODEL: &str = "gemini-nano-banana-3";
pub const OPENROUTER_MODEL: &str = "openai/gpt-image-2.6-flare";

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
        .with_context(|| format!("image cache is missing: {}", dir.display()))?;
    let path = match variant {
        Artwork::Card => card::generate(&episode.show, root, &dir, duration, force)?,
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

/// The model an `auto` cover would use, from the attributes and the provider
/// registry. The default depends on the resolved kind, not on the name.
pub fn model_label(show: &Show, providers: &Providers) -> String {
    if let Some(model) = show
        .artwork_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        return model.to_string();
    }
    let provider = show
        .artwork_provider
        .as_deref()
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .unwrap_or(DEFAULT_PROVIDER);
    match providers.kind(provider) {
        Some(Kind::Gemini) => GEMINI_MODEL.to_string(),
        Some(Kind::OpenRouter) => OPENROUTER_MODEL.to_string(),
        _ => OPENAI_MODEL.to_string(),
    }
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
    fn models_follow_the_resolved_provider_kind() {
        let providers = crate::tts::config::Providers::from_toml(
            "[providers.house]\nkind = \"gemini\"\n",
            &|_| None,
        )
        .unwrap();
        let mut show = episode("auto").show;
        assert_eq!(model_label(&show, &providers), OPENAI_MODEL);
        show.artwork_provider = Some("gemini".to_string());
        assert_eq!(model_label(&show, &providers), GEMINI_MODEL);
        show.artwork_provider = Some("house".to_string());
        assert_eq!(model_label(&show, &providers), GEMINI_MODEL);
        show.artwork_provider = Some("openrouter".to_string());
        assert_eq!(model_label(&show, &providers), OPENROUTER_MODEL);
        show.artwork_model = Some("custom-model".to_string());
        assert_eq!(model_label(&show, &providers), "custom-model");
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

        let _lock = card::TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        // A stub ffmpeg records every card conversion and writes a PNG signature.
        // Anything else is delegated to the real binary, so parallel tests that
        // need ffmpeg keep working while PATH points at the stub.
        let root = dir("card-force");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.join("ffmpeg.log");
        // Without a real ffmpeg, anything that is not a card conversion fails
        // rather than re-entering this stub.
        let fallback = match which_ffmpeg() {
            Some(real) => format!("exec \"{}\" \"$@\"\n", real.display()),
            None => "exit 1\n".to_string(),
        };
        let script = bin.join("ffmpeg");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 last=\n\
                 for arg in \"$@\"; do last=$arg; done\n\
                 case \"$last\" in\n\
                 *.tmp.png)\n\
                   printf '%s\\n' \"$@\" >> \"$TALKMASTER_FAKE_FFMPEG_LOG\"\n\
                   printf '\\211PNG\\r\\n\\032\\n' > \"$last\"\n\
                   exit 0;;\n\
                 esac\n\
                 {fallback}"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut path = std::ffi::OsString::from(bin.as_os_str());
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let _path = EnvGuard::set("PATH", path);
        let _log = EnvGuard::set("TALKMASTER_FAKE_FFMPEG_LOG", log.as_os_str());

        let mut episode = episode("card");
        episode.show.name = "A title with umlauts: äöü".to_string();
        let cache = images_dir(&root).join(format!(
            "{}.png",
            card::cache_key(&episode.show, "1:01", &card_font())
        ));
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();

        generate(&mut episode, &root, &config(""), 61.0, false).unwrap();
        assert!(!log.exists(), "ffmpeg ran for a cached cover");
        assert_eq!(std::fs::read(&cache).unwrap(), b"cached");

        // `generate` points the show at the cache, so ask for the card again.
        episode.show.artwork = Some("card".to_string());
        generate(&mut episode, &root, &config(""), 61.0, true).unwrap();
        assert!(log.exists(), "ffmpeg was not invoked for a forced cover");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains(".tmp.ppm"), "{calls}");
        assert!(calls.contains(".tmp.png"), "{calls}");
        let written = std::fs::read(&cache).unwrap();
        assert!(written.starts_with(b"\x89PNG"), "no PNG from the stub");
        let ppm = cache.with_extension(format!("{}.tmp.ppm", std::process::id()));
        assert!(!ppm.exists(), "PPM left behind: {}", ppm.display());
    }

    #[cfg(unix)]
    fn which_ffmpeg() -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("ffmpeg"))
                .find(|candidate| candidate.is_file())
        })
    }

    #[cfg(unix)]
    struct EnvGuard {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl EnvGuard {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let old = std::env::var_os(key);
            // SAFETY: tests that mutate the environment restore it before
            // returning; the values only affect the ffmpeg lookup.
            unsafe { std::env::set_var(key, value) };
            Self { key, old }
        }
    }

    #[cfg(unix)]
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(value) => unsafe { std::env::set_var(self.key, value) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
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
            remote::cache_key(&backend, OPENAI_MODEL, "two microphones")
        ));
        assert_eq!(backend.kind, Kind::OpenAiCompatible);
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::write(&expected, b"png").unwrap();
        generate(&mut episode, &root, &config, 0.0, false).unwrap();
        assert!(episode.show.artwork.as_ref().unwrap().ends_with(".png"));
        assert_eq!(std::fs::read(expected).unwrap(), b"png");
    }
}
