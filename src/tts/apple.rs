use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::model::Voice;
use crate::tts::to_mix_rate;

/// Synthesize one unit through `/usr/bin/say` and return raw 24 kHz mono
/// little-endian PCM, like every other backend. `say` cannot write to stdout
/// and needs a file format, so the WAV lands in a temp file beside the cache
/// file and goes through the shared converter (its `FLLR` chunk rules out a
/// fixed-offset header strip).
pub fn synthesize(voice: &Voice, text: &str, cache_file: &Path) -> Result<Vec<u8>> {
    ensure_macos()?;
    let temp = cache_file.with_extension("say.wav");
    let output = run(voice, text, &temp)?;
    let read = std::fs::read(&temp);
    let _ = std::fs::remove_file(&temp);
    if !output.status.success() {
        bail!(
            "say für Stimme {} scheiterte: {}",
            voice.name,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let wav = read.with_context(|| format!("say lieferte kein Audio für Stimme {}", voice.name))?;
    if wav.is_empty() {
        bail!("say lieferte kein Audio für Stimme {}", voice.name);
    }
    to_mix_rate(&wav)
}

fn run(voice: &Voice, text: &str, output_path: &Path) -> Result<std::process::Output> {
    let mut child = Command::new("say")
        .arg("-v")
        .arg(&voice.name)
        .args([
            "--file-format=WAVE",
            "--data-format=LEI16@24000",
            "-f",
            "-",
            "-o",
        ])
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("say startet nicht (Apple-Sprachausgabe)")?;
    let mut stdin = child.stdin.take().context("say stdin fehlt")?;
    std::io::Write::write_all(&mut stdin, text.as_bytes()).context("say nimmt den Text nicht")?;
    drop(stdin);
    child.wait_with_output().context("say endet nicht")
}

/// Check that every requested voice is installed. An empty request is a no-op
/// before the platform is consulted, so a fully cached render needs no `say`.
pub fn ensure_voices(needed: &[String]) -> Result<()> {
    if needed.is_empty() {
        return Ok(());
    }
    ensure_macos()?;
    let installed = installed_voices()?;
    check_installed(needed, &installed)
}

fn ensure_macos() -> Result<()> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        bail!("Apple-Sprachausgabe gibt es nur unter macOS")
    }
}

fn installed_voices() -> Result<Vec<String>> {
    let output = std::process::Command::new("say")
        .args(["-v", "?"])
        .output()
        .context("say startet nicht (Apple-Sprachausgabe)")?;
    if !output.status.success() {
        bail!(
            "say -v '?' scheiterte: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_voices(&String::from_utf8_lossy(&output.stdout)))
}

/// `say -v '?'` prints `name <padding> locale <padding> # sample`. The padding
/// varies, so the sample is cut off, the tail is taken as the locale, and
/// everything before it is the name — including spaces and parentheses.
pub fn parse_voices(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let head = line.split('#').next()?.trim();
            let (name, locale) = head.rsplit_once(' ')?;
            let name = name.trim();
            (is_locale(locale) && !name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn is_locale(token: &str) -> bool {
    let Some((language, region)) = token.split_once('_') else {
        return false;
    };
    (2..=3).contains(&language.len())
        && language.bytes().all(|byte| byte.is_ascii_alphabetic())
        && region.len() == 2
        && region.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// `say` silently falls back to the system default for an unknown voice, so the
/// catalogue is the only place a typo can be caught. Report every unknown name
/// at once, in the order the document asked for them.
pub fn check_installed(needed: &[String], installed: &[String]) -> Result<()> {
    let mut unknown: Vec<&str> = Vec::new();
    for name in needed {
        if installed.iter().any(|voice| voice == name) || unknown.contains(&name.as_str()) {
            continue;
        }
        unknown.push(name.as_str());
    }
    if unknown.is_empty() {
        return Ok(());
    }
    bail!(
        "unbekannte Apple-Stimme(n): {} — `say -v '?'` zeigt die installierten Stimmen",
        unknown.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_voices_reads_padded_names_and_parentheses() {
        let text = "Anna                de_DE    # Hallo! Ich heiße Anna.\n\
                    Anna (Premium)      de_DE    # Hallo! Ich heiße Anna.\n\
                    Eddy (Deutsch (Deutschland)) de_DE    # Hallo! Ich heiße Eddy.\n\
                    Bad News            en_US    # Hello! My name is Bad News.\n";
        assert_eq!(
            parse_voices(text),
            vec![
                "Anna".to_string(),
                "Anna (Premium)".to_string(),
                "Eddy (Deutsch (Deutschland))".to_string(),
                "Bad News".to_string(),
            ]
        );
    }

    #[test]
    fn parse_voices_skips_lines_without_a_locale() {
        assert!(parse_voices("Noise\n\n").is_empty());
    }

    #[test]
    fn check_installed_reports_every_unknown_name_and_matches_exactly() {
        let installed = vec!["Anna".to_string(), "Petra (Premium)".to_string()];
        let error = check_installed(
            &[
                "Anna (Premium)".to_string(),
                "Petra (Premium)".to_string(),
                "Foo".to_string(),
            ],
            &installed,
        )
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("Anna (Premium)"), "{text}");
        assert!(text.contains("Foo"), "{text}");
        assert!(!text.contains("Petra"), "{text}");
        assert!(text.contains("say -v '?'"), "{text}");
        assert!(check_installed(&["Anna".to_string()], &installed).is_ok());
    }

    #[test]
    fn an_empty_request_never_touches_the_platform() {
        assert!(ensure_voices(&[]).is_ok());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_real_request_off_macos_names_the_platform() {
        let error = ensure_voices(&["Anna".to_string()]).unwrap_err();
        assert!(error.to_string().contains("nur unter macOS"), "{error}");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn synthesis_off_macos_is_refused() {
        let error = synthesize(
            &voice("Anna"),
            "Hallo.",
            std::path::Path::new("/tmp/talkmaster-x.wav"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("nur unter macOS"), "{error}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn say_produces_raw_pcm_for_an_installed_voice() {
        let Ok(installed) = installed_voices() else {
            return;
        };
        let Some(name) = ["Anna (Premium)", "Anna (Enhanced)", "Anna", "Samantha", "Alex"]
            .into_iter()
            .find(|name| installed.iter().any(|voice| voice == name))
        else {
            eprintln!("übersprungen: keine Teststimme installiert");
            return;
        };
        if !have_ffmpeg() {
            eprintln!("übersprungen: kein ffmpeg");
            return;
        }
        let dir = std::env::temp_dir().join(format!("talkmaster-apple-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache_file = dir.join("unit.wav");
        let pcm = synthesize(&voice(name), "Hallo Welt.", &cache_file).unwrap();
        assert!(!pcm.is_empty());
        assert!(!pcm.starts_with(b"RIFF"));
        assert_eq!(pcm.len() % 2, 0);
        assert!(
            pcm.len() as f64 / 2.0 / crate::tts::TTS_RATE as f64 > 0.2,
            "zu kurz: {} bytes",
            pcm.len()
        );
        assert!(
            !cache_file.with_extension("say.wav").exists(),
            "temporäre Datei liegt noch herum"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn voice(name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "apple".into(),
            model: "-".into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    fn have_ffmpeg() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}
