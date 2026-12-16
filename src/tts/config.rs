use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// A speech backend kind. The names are what episodes and `talkmaster.toml`
/// refer to; each network kind dispatches to its own request module (silent
/// dispatches nowhere, OpenRouter stays in `tts.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Silent,
    Apple,
    OpenRouter,
    OpenAi,
    Gemini,
    ElevenLabs,
    OpenAiCompatible,
}

impl Kind {
    /// Every accepted name, in the order they are documented.
    const NAMES: [&'static str; 7] = [
        "silent",
        "apple",
        "openrouter",
        "openai",
        "gemini",
        "elevenlabs",
        "openai-compatible",
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "silent" => Kind::Silent,
            "apple" => Kind::Apple,
            "openrouter" => Kind::OpenRouter,
            "openai" => Kind::OpenAi,
            "gemini" => Kind::Gemini,
            "elevenlabs" => Kind::ElevenLabs,
            "openai-compatible" => Kind::OpenAiCompatible,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Silent => "silent",
            Kind::Apple => "apple",
            Kind::OpenRouter => "openrouter",
            Kind::OpenAi => "openai",
            Kind::Gemini => "gemini",
            Kind::ElevenLabs => "elevenlabs",
            Kind::OpenAiCompatible => "openai-compatible",
        }
    }

    pub fn is_network(self) -> bool {
        !matches!(self, Kind::Silent | Kind::Apple)
    }

    /// Whether a request needs a credential at all. A compatible endpoint may
    /// run unauthenticated on a private network.
    pub fn requires_key(self) -> bool {
        matches!(
            self,
            Kind::OpenRouter | Kind::OpenAi | Kind::Gemini | Kind::ElevenLabs
        )
    }

    /// Key variables, first set wins.
    fn key_env(self) -> &'static [&'static str] {
        match self {
            Kind::Silent => &[],
            Kind::Apple => &[],
            Kind::OpenRouter => &["OPENROUTER_API_KEY", "TALKMASTER_TTS_API_KEY"],
            Kind::OpenAi => &["OPENAI_API_KEY", "TALKMASTER_TTS_API_KEY"],
            Kind::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY", "TALKMASTER_TTS_API_KEY"],
            Kind::ElevenLabs => &["ELEVENLABS_API_KEY", "TALKMASTER_TTS_API_KEY"],
            Kind::OpenAiCompatible => &["TALKMASTER_TTS_API_KEY"],
        }
    }

    /// Base URL variables, first set wins.
    fn base_env(self) -> &'static [&'static str] {
        match self {
            Kind::Silent => &[],
            Kind::Apple => &[],
            Kind::OpenRouter => &["OPENROUTER_BASE_URL", "TALKMASTER_TTS_ENDPOINT"],
            Kind::OpenAi => &["OPENAI_BASE_URL", "TALKMASTER_TTS_ENDPOINT"],
            Kind::Gemini => &["GEMINI_BASE_URL"],
            Kind::ElevenLabs => &["ELEVENLABS_BASE_URL"],
            Kind::OpenAiCompatible => &["TALKMASTER_TTS_ENDPOINT"],
        }
    }

    fn default_base(self) -> Option<&'static str> {
        match self {
            Kind::Silent => Some(""),
            Kind::Apple => Some(""),
            Kind::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Kind::OpenAi => Some("https://api.openai.com/v1"),
            Kind::Gemini => Some("https://generativelanguage.googleapis.com/v1beta"),
            Kind::ElevenLabs => Some("https://api.elevenlabs.io/v1"),
            Kind::OpenAiCompatible => None,
        }
    }

    fn auth_header(self) -> &'static str {
        match self {
            Kind::Gemini => "x-goog-api-key",
            Kind::ElevenLabs => "xi-api-key",
            _ => "Authorization",
        }
    }
}

/// How a backend finds its credential. Nothing is read while a document is
/// parsed: a fully cached render must work without any key in the environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiKey {
    None,
    Env(Vec<String>),
    Literal(String),
}

impl ApiKey {
    /// The first variable that is set. A literal is expanded here, so a
    /// `${VAR}` that is unset fails when the request is made, not at load time.
    pub fn get_with(&self, env: &dyn Fn(&str) -> Option<String>) -> Result<Option<String>> {
        match self {
            ApiKey::None => Ok(None),
            ApiKey::Env(names) => Ok(names.iter().find_map(|name| env(name))),
            ApiKey::Literal(text) => Ok(Some(expand(text, env)?)),
        }
    }

    /// Where the credential would come from, for the trace log. Never the
    /// credential itself.
    pub fn describe(&self) -> String {
        match self {
            ApiKey::None => "API key".to_string(),
            ApiKey::Env(names) => names.join(" or "),
            ApiKey::Literal(_) => "from talkmaster.toml".to_string(),
        }
    }
}

/// A resolved provider: where to send a request and how to authenticate it.
#[derive(Clone, Debug)]
pub struct Backend {
    pub kind: Kind,
    /// The name the voice asked for, whether a built-in kind or a config entry.
    pub name: String,
    pub base_url: String,
    pub key: ApiKey,
}

impl Backend {
    pub fn endpoint(&self, model: &str) -> String {
        match self.kind {
            Kind::Silent | Kind::Apple => String::new(),
            Kind::Gemini => format!("{}/models/{model}:generateContent", self.base_url),
            _ => format!("{}/audio/speech", self.base_url),
        }
    }

    pub fn auth_header(&self) -> Result<Option<(&'static str, String)>> {
        self.auth_header_with(&|name| std::env::var(name).ok())
    }

    pub fn auth_header_with(
        &self,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<(&'static str, String)>> {
        let key = self.key.get_with(env)?.filter(|key| !key.trim().is_empty());
        let Some(key) = key else {
            if self.kind.requires_key() {
                bail!(
                    "{} is not set (provider {})",
                    self.key.describe(),
                    self.name
                );
            }
            return Ok(None);
        };
        let value = match self.kind {
            Kind::Gemini | Kind::ElevenLabs => key,
            _ => format!("Bearer {key}"),
        };
        Ok(Some((self.kind.auth_header(), value)))
    }
}

/// Provider names from `talkmaster.toml`, on top of the built-in kinds.
#[derive(Debug, Default)]
pub struct Providers {
    entries: HashMap<String, Entry>,
}

#[derive(Debug)]
struct Entry {
    kind: Kind,
    base_url: Option<String>,
    key: Option<ApiKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default)]
    providers: HashMap<String, EntryConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryConfig {
    kind: String,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    api_key_env: Option<String>,
}

impl Providers {
    pub fn from_toml(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Providers> {
        let file: FileConfig = toml::from_str(text)?;
        let mut entries = HashMap::new();
        for (name, entry) in file.providers {
            let kind = Kind::parse(&entry.kind).with_context(|| {
                format!(
                    "unknown kind for {name}: {}; valid kinds are {}",
                    entry.kind,
                    Kind::NAMES.join(", ")
                )
            })?;
            if entry.api_key.is_some() && entry.api_key_env.is_some() {
                bail!("{name}: api_key and api_key_env are mutually exclusive");
            }
            let base_url = match entry.base_url {
                Some(base) => Some(normalize_base(&expand(&base, env)?)),
                None => None,
            };
            let key = match (entry.api_key, entry.api_key_env) {
                (Some(text), _) => Some(ApiKey::Literal(text)),
                (None, Some(variable)) => Some(ApiKey::Env(vec![expand(&variable, env)?])),
                (None, None) => None,
            };
            entries.insert(
                name,
                Entry {
                    kind,
                    base_url,
                    key,
                },
            );
        }
        Ok(Providers { entries })
    }

    /// Explicit path, else `TALKMASTER_CONFIG`, else `talkmaster.toml` at the
    /// document root. Only the default may be absent.
    pub fn load(root: &Path, explicit: Option<&Path>) -> Result<Providers> {
        let env = |name: &str| std::env::var(name).ok();
        let (path, required) = match explicit {
            Some(path) => (path.to_path_buf(), true),
            None => match env("TALKMASTER_CONFIG") {
                Some(path) => (PathBuf::from(path), true),
                None => (root.join("talkmaster.toml"), false),
            },
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if !required && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Providers::default());
            }
            Err(error) => bail!("configuration {}: {error}", path.display()),
        };
        Self::from_toml(&text, &env)
            .map_err(|error| anyhow::anyhow!("configuration {}: {error}", path.display()))
    }

    /// The kind behind a provider name: a `talkmaster.toml` entry wins over a
    /// built-in name, exactly as `resolve` does, but nothing is resolved and no
    /// key or base URL is read. Used by policy decisions (`check`, `bom`).
    pub fn kind(&self, name: &str) -> Option<Kind> {
        match self.entries.get(name) {
            Some(entry) => Some(entry.kind),
            None => Kind::parse(name),
        }
    }

    pub fn resolve(&self, name: &str) -> Result<Backend> {
        self.resolve_with(name, &|name| std::env::var(name).ok())
    }

    pub fn resolve_with(
        &self,
        name: &str,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Backend> {
        // A configured entry wins over a built-in name, so `[providers.openai]`
        // can point at a proxy and supply its own credential.
        if let Some(entry) = self.entries.get(name) {
            let base_url = if entry.kind == Kind::Apple {
                // Apple names a voice, not an endpoint; a configured URL would
                // only split the cache for no effect.
                String::new()
            } else {
                match &entry.base_url {
                    Some(base) => base.clone(),
                    None => base_for(entry.kind, name, env)?,
                }
            };
            return Ok(Backend {
                kind: entry.kind,
                name: name.to_string(),
                base_url,
                key: entry.key.clone().unwrap_or_else(|| default_key(entry.kind)),
            });
        }
        if let Some(kind) = Kind::parse(name) {
            return Ok(Backend {
                kind,
                name: name.to_string(),
                base_url: base_for(kind, name, env)?,
                key: default_key(kind),
            });
        }
        bail!("unknown TTS provider: {name} (entries come from talkmaster.toml or --config)")
    }
}

fn default_key(kind: Kind) -> ApiKey {
    match kind {
        Kind::Silent | Kind::Apple => ApiKey::None,
        _ => ApiKey::Env(kind.key_env().iter().map(|name| name.to_string()).collect()),
    }
}

fn base_for(kind: Kind, name: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    if matches!(kind, Kind::Silent | Kind::Apple) {
        return Ok(String::new());
    }
    for candidate in kind.base_env() {
        if let Some(base) = env(candidate) {
            return Ok(normalize_base(&base));
        }
    }
    match kind.default_base() {
        Some(base) => Ok(base.to_string()),
        None => bail!(
            "{name} is missing base_url; set TALKMASTER_TTS_ENDPOINT or add an entry to talkmaster.toml"
        ),
    }
}

/// Accept a base URL or a legacy full endpoint: `TALKMASTER_TTS_ENDPOINT` used
/// to name `.../audio/speech` directly.
fn normalize_base(url: &str) -> String {
    let base = url.trim().trim_end_matches('/');
    match base.strip_suffix("/audio/speech") {
        Some(base) => base.trim_end_matches('/').to_string(),
        None => base.to_string(),
    }
}

/// Replace `${VAR}` with the variable's value. An unset variable is an error
/// at the point of use, so deferred keys stay deferred.
fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        expanded.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .with_context(|| format!("unexpected ${{ in {text}"))?;
        let name = &after[..end];
        let value = env(name).with_context(|| format!("{name} is not set"))?;
        expanded.push_str(&value);
        rest = &after[end + 1..];
    }
    expanded.push_str(rest);
    Ok(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn builtin_openai_resolves_without_reading_the_key() {
        let backend = Providers::default()
            .resolve_with("openai", &env_of(&[]))
            .unwrap();
        assert_eq!(backend.kind, Kind::OpenAi);
        assert_eq!(backend.name, "openai");
        assert_eq!(backend.base_url, "https://api.openai.com/v1");
        let error = backend.auth_header_with(&env_of(&[])).unwrap_err();
        assert!(error.to_string().contains("(provider openai)"), "{error}");
    }

    #[test]
    fn config_entry_beats_the_environment_and_expands() {
        let text = r#"
[providers.local]
kind = "openai-compatible"
base_url = "${LOCAL_BASE}"
api_key_env = "LOCAL_KEY"
"#;
        let env = env_of(&[
            ("LOCAL_BASE", "http://127.0.0.1:9000/v1/"),
            ("TALKMASTER_TTS_ENDPOINT", "http://wrong.example/v1"),
        ]);
        let providers = Providers::from_toml(text, &env).unwrap();
        let backend = providers.resolve_with("local", &env).unwrap();
        assert_eq!(backend.base_url, "http://127.0.0.1:9000/v1");
        assert_eq!(backend.key, ApiKey::Env(vec!["LOCAL_KEY".to_string()]));
    }

    #[test]
    fn per_kind_environment_beats_the_global_override() {
        let env = env_of(&[
            ("OPENAI_BASE_URL", "http://a.example/v1"),
            ("TALKMASTER_TTS_ENDPOINT", "http://b.example/v1"),
        ]);
        let backend = Providers::default().resolve_with("openai", &env).unwrap();
        assert_eq!(backend.base_url, "http://a.example/v1");
    }

    #[test]
    fn legacy_full_endpoint_is_reduced_to_its_base() {
        let env = env_of(&[(
            "TALKMASTER_TTS_ENDPOINT",
            "https://openrouter.ai/api/v1/audio/speech",
        )]);
        let backend = Providers::default()
            .resolve_with("openrouter", &env)
            .unwrap();
        assert_eq!(backend.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(
            backend.endpoint("m"),
            "https://openrouter.ai/api/v1/audio/speech"
        );
    }

    #[test]
    fn compatible_needs_a_base() {
        let error = Providers::default()
            .resolve_with("openai-compatible", &env_of(&[]))
            .unwrap_err();
        assert!(error.to_string().contains("TALKMASTER_TTS_ENDPOINT"));
    }

    #[test]
    fn compatible_without_a_key_sends_no_auth() {
        let env = env_of(&[("TALKMASTER_TTS_ENDPOINT", "http://127.0.0.1:9000/v1")]);
        let backend = Providers::default()
            .resolve_with("openai-compatible", &env)
            .unwrap();
        assert_eq!(backend.auth_header_with(&env).unwrap(), None);
    }

    #[test]
    fn gemini_uses_its_own_base_and_header() {
        let env = env_of(&[("GOOGLE_API_KEY", "k")]);
        let backend = Providers::default().resolve_with("gemini", &env).unwrap();
        assert_eq!(
            backend.base_url,
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(
            backend.endpoint("gemini-3.8-flash-tts"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash-tts:generateContent"
        );
        assert_eq!(
            backend.auth_header_with(&env).unwrap(),
            Some(("x-goog-api-key", "k".to_string()))
        );
    }

    #[test]
    fn unknown_provider_is_an_error() {
        let error = Providers::default()
            .resolve_with("openaii", &env_of(&[]))
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("openaii"), "{text}");
        assert!(text.contains("talkmaster.toml"), "{text}");
    }

    #[test]
    fn a_shadowing_entry_without_a_base_uses_the_environment() {
        let text = r#"
[providers.openai]
kind = "openai"
"#;
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        let env = env_of(&[("OPENAI_BASE_URL", "http://127.0.0.1:9000/v1")]);
        let backend = providers.resolve_with("openai", &env).unwrap();
        assert_eq!(backend.base_url, "http://127.0.0.1:9000/v1");
    }

    #[test]
    fn unknown_config_fields_and_kinds_are_rejected() {
        let env = env_of(&[]);
        assert!(
            Providers::from_toml("[providers.x]\nkind = \"openai\"\nbaseurl = \"x\"\n", &env)
                .is_err()
        );
        assert!(Providers::from_toml("[providers.x]\nkind = \"claude\"\n", &env).is_err());
    }

    #[test]
    fn an_entry_shadows_a_builtin_name() {
        let text = r#"
[providers.openai]
kind = "openai"
base_url = "http://127.0.0.1:9000/v1"
api_key = "local-key"
"#;
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        let backend = providers.resolve_with("openai", &env_of(&[])).unwrap();
        assert_eq!(backend.base_url, "http://127.0.0.1:9000/v1");
        assert_eq!(
            backend.auth_header_with(&env_of(&[])).unwrap(),
            Some(("Authorization", "Bearer local-key".to_string()))
        );
    }

    #[test]
    fn kind_answers_without_resolving_a_base_or_key() {
        let text = r#"
[providers.house]
kind = "gemini"
"#;
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        assert_eq!(providers.kind("house"), Some(Kind::Gemini));
        assert_eq!(providers.kind("openai"), Some(Kind::OpenAi));
        assert_eq!(providers.kind("nope"), None);

        // The entry shadows the built-in name for policy too.
        let shadowed = Providers::from_toml(
            "[providers.openai]\nkind = \"openai-compatible\"\n",
            &env_of(&[]),
        )
        .unwrap();
        assert_eq!(shadowed.kind("openai"), Some(Kind::OpenAiCompatible));
    }

    #[test]
    fn literal_key_expansion_is_deferred() {
        let text = r#"
[providers.cloud]
kind = "openai"
api_key = "${OPENAI_API_KEY}"
"#;
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        let backend = providers.resolve_with("cloud", &env_of(&[])).unwrap();
        let error = backend.auth_header_with(&env_of(&[])).unwrap_err();
        assert!(error.to_string().contains("OPENAI_API_KEY"));
    }

    #[test]
    fn apple_needs_no_key_or_base() {
        let backend = Providers::default()
            .resolve_with("apple", &env_of(&[]))
            .unwrap();
        assert_eq!(backend.kind, Kind::Apple);
        assert_eq!(backend.base_url, "");
        assert_eq!(backend.key, ApiKey::None);
        assert_eq!(backend.auth_header_with(&env_of(&[])).unwrap(), None);
        assert!(!Kind::Apple.is_network());
        assert!(!Kind::Apple.requires_key());
    }

    #[test]
    fn an_entry_can_select_apple() {
        let providers =
            Providers::from_toml("[providers.studio]\nkind = \"apple\"\n", &env_of(&[])).unwrap();
        let backend = providers.resolve_with("studio", &env_of(&[])).unwrap();
        assert_eq!(backend.kind, Kind::Apple);
        assert_eq!(backend.base_url, "");
    }

    #[test]
    fn apple_ignores_a_configured_base_url() {
        let text = "[providers.studio]\nkind = \"apple\"\nbase_url = \"https://ignored.example\"\n";
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        let backend = providers.resolve_with("studio", &env_of(&[])).unwrap();
        assert_eq!(backend.base_url, "");
    }

    #[test]
    fn elevenlabs_resolves_with_its_key_and_base() {
        let env = env_of(&[("ELEVENLABS_API_KEY", "xi-key")]);
        let backend = Providers::default()
            .resolve_with("elevenlabs", &env)
            .unwrap();
        assert_eq!(backend.kind, Kind::ElevenLabs);
        assert_eq!(backend.base_url, "https://api.elevenlabs.io/v1");
        assert!(Kind::ElevenLabs.is_network());
        assert!(Kind::ElevenLabs.requires_key());
        assert_eq!(
            backend.auth_header_with(&env).unwrap(),
            Some(("xi-api-key", "xi-key".to_string()))
        );
    }

    #[test]
    fn elevenlabs_needs_a_key() {
        let backend = Providers::default()
            .resolve_with("elevenlabs", &env_of(&[]))
            .unwrap();
        let error = backend.auth_header_with(&env_of(&[])).unwrap_err();
        assert!(error.to_string().contains("ELEVENLABS_API_KEY"), "{error}");
    }

    #[test]
    fn elevenlabs_base_env_and_entry_override_the_default() {
        let env = env_of(&[
            (
                "ELEVENLABS_BASE_URL",
                "https://api.eu.residency.elevenlabs.io/v1/",
            ),
            ("ELEVENLABS_API_KEY", "k"),
        ]);
        let backend = Providers::default()
            .resolve_with("elevenlabs", &env)
            .unwrap();
        assert_eq!(
            backend.base_url,
            "https://api.eu.residency.elevenlabs.io/v1"
        );

        let providers = Providers::from_toml(
            "[providers.studio]\nkind = \"elevenlabs\"\nbase_url = \"https://api.us.elevenlabs.io/v1\"\n",
            &env_of(&[]),
        )
        .unwrap();
        let studio = providers.resolve_with("studio", &env_of(&[])).unwrap();
        assert_eq!(studio.kind, Kind::ElevenLabs);
        assert_eq!(studio.base_url, "https://api.us.elevenlabs.io/v1");
    }

    #[test]
    fn missing_configuration_error_is_english() {
        let path = std::env::temp_dir().join(format!(
            "talkmaster-missing-config-{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let error = Providers::load(std::env::temp_dir().as_path(), Some(&path))
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("configuration "), "{error}");
        assert!(error.contains("No such file"), "{error}");
    }
}
