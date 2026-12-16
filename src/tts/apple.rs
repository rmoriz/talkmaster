use std::path::{Path, PathBuf};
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
    let temp = temp_path(cache_file);
    let output = run(voice, text, &temp)?;
    let read = std::fs::read(&temp);
    let _ = std::fs::remove_file(&temp);
    if !output.status.success() {
        bail!(
            "say failed for voice {}: {}",
            voice.name,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let wav = read.with_context(|| format!("say produced no audio for voice {}", voice.name))?;
    transcode(&wav, &voice.name)
}

/// Decode the WAV `say` wrote and refuse a take without samples. `say` exits 0
/// and writes a header-only file when the input produces no speech, so an empty
/// picture here is the real "no audio" signal and must not be cached.
fn transcode(wav: &[u8], name: &str) -> Result<Vec<u8>> {
    if wav.is_empty() {
        bail!("say produced no audio for voice {name}");
    }
    let pcm = to_mix_rate(wav)?;
    if pcm.is_empty() {
        bail!("say produced no audio for voice {name}");
    }
    Ok(pcm)
}

/// Unit keys are unique per render, but the same key can be requested by two
/// concurrent renders over one cache directory. The process id keeps their
/// temp files apart; the file is removed after every attempt, success or not.
fn temp_path(cache_file: &Path) -> PathBuf {
    cache_file.with_extension(format!("say.{}.wav", std::process::id()))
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
        .context("say does not start (Apple speech synthesis)")?;
    let mut stdin = child.stdin.take().context("say stdin is missing")?;
    std::io::Write::write_all(&mut stdin, text.as_bytes())
        .context("say does not accept the text")?;
    drop(stdin);
    child.wait_with_output().context("say does not finish")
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
        bail!("Apple speech synthesis is only available on macOS")
    }
}

fn installed_voices() -> Result<Vec<String>> {
    let output = std::process::Command::new("say")
        .args(["-v", "?"])
        .output()
        .context("say does not start (Apple speech synthesis)")?;
    if !output.status.success() {
        bail!(
            "say -v '?' failed: {}",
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
        && (2..=3).contains(&region.len())
        && region
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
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
        "unknown Apple voice(s): {} — `say -v '?'` lists the installed voices",
        unknown.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_voices_reads_padded_names_and_parentheses() {
        let text = "Anna                de_DE    # Hello! My name is Anna.\n\
                    Anna (Premium)      de_DE    # Hello! My name is Anna.\n\
                    Eddy (Deutsch (Deutschland)) de_DE    # Hello! My name is Eddy.\n\
                    Bad News            en_US    # Hello! My name is Bad News.\n\
                    Majed               ar_001   # مرحبًا! اسمي ماجد.\n";
        assert_eq!(
            parse_voices(text),
            vec![
                "Anna".to_string(),
                "Anna (Premium)".to_string(),
                "Eddy (Deutsch (Deutschland))".to_string(),
                "Bad News".to_string(),
                "Majed".to_string(),
            ]
        );
    }

    #[test]
    fn check_installed_accepts_a_three_digit_region() {
        assert!(check_installed(&["Majed".to_string()], &["Majed".to_string()]).is_ok());
    }

    /// `say` exits 0 on input that produces no speech and writes a 4096-byte
    /// header-only WAV (fmt + FLLR + empty data). The WAV is never empty, so the
    /// picture has to be checked after decoding.
    fn header_only_wav() -> Vec<u8> {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(4096u32 - 8).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&24_000u32.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"FLLR");
        wav.extend_from_slice(&4044u32.to_le_bytes());
        wav.extend_from_slice(&[0u8; 4044]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav
    }

    #[test]
    fn a_header_only_wav_is_reported_as_no_audio() {
        if !have_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let error = transcode(&header_only_wav(), "Anna").unwrap_err();
        assert!(error.to_string().contains("no audio"), "{error}");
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
        assert!(
            error.to_string().contains("only available on macOS"),
            "{error}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn synthesis_off_macos_is_refused() {
        let error = synthesize(
            &voice("Anna"),
            "Hello.",
            std::path::Path::new("/tmp/talkmaster-x.wav"),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("only available on macOS"),
            "{error}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn say_produces_raw_pcm_for_an_installed_voice() {
        let Ok(installed) = installed_voices() else {
            return;
        };
        let Some(name) = [
            "Anna (Premium)",
            "Anna (Enhanced)",
            "Anna",
            "Samantha",
            "Alex",
        ]
        .into_iter()
        .find(|name| installed.iter().any(|voice| voice == name)) else {
            eprintln!("skipped: no test voice installed");
            return;
        };
        if !have_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let dir = std::env::temp_dir().join(format!("talkmaster-apple-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A second identical take gives the WAV. Its declared data size is the
        // only honest expectation: `say` puts an FLLR chunk before the samples,
        // so a fixed 44-byte header strip would still look like plausible audio.
        let probe = dir.join("probe.wav");
        run(&voice(name), "Hello world.", &probe).unwrap();
        let wav = std::fs::read(&probe).unwrap();
        let declared = data_len(&wav);
        assert!(declared > 0, "test WAV without a data chunk");

        let cache_file = dir.join("unit.wav");
        let pcm = synthesize(&voice(name), "Hello world.", &cache_file).unwrap();
        assert!(!pcm.is_empty());
        assert!(!pcm.starts_with(b"RIFF"));
        assert_eq!(pcm.len() % 2, 0);
        assert_eq!(
            pcm.len(),
            declared,
            "PCM must be exactly the data chunk, not the rest after a fixed header"
        );
        assert!(
            pcm.len() as f64 / 2.0 / crate::tts::TTS_RATE as f64 > 0.2,
            "too short: {} bytes",
            pcm.len()
        );
        assert!(
            !temp_path(&cache_file).exists(),
            "temporary file is still lying around"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    fn data_len(wav: &[u8]) -> usize {
        let mut offset = 12;
        while offset + 8 <= wav.len() {
            let id = &wav[offset..offset + 4];
            let size = u32::from_le_bytes(wav[offset + 4..offset + 8].try_into().unwrap()) as usize;
            if id == b"data" {
                return size;
            }
            offset += 8 + size + (size & 1);
        }
        0
    }

    #[test]
    fn the_temp_file_names_the_process() {
        let temp = temp_path(std::path::Path::new("/nonexistent/abc.wav"));
        assert_eq!(
            temp,
            std::path::PathBuf::from(format!("/nonexistent/abc.say.{}.wav", std::process::id()))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_take_without_speech_is_refused_end_to_end() {
        let Ok(installed) = installed_voices() else {
            return;
        };
        let Some(name) = [
            "Anna (Premium)",
            "Anna (Enhanced)",
            "Anna",
            "Samantha",
            "Alex",
        ]
        .into_iter()
        .find(|name| installed.iter().any(|voice| voice == name)) else {
            return;
        };
        if !have_ffmpeg() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("talkmaster-apple-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let error = synthesize(&voice(name), "\u{200b}", &dir.join("unit.wav")).unwrap_err();
        assert!(error.to_string().contains("no audio"), "{error}");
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
