use anyhow::{Context, Result, bail};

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
}
