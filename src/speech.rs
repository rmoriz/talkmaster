use std::path::Path;

use anyhow::{Context, Result, bail};
use regex::{Regex, RegexBuilder};

use crate::model::*;
use crate::log;
use crate::parse::SPLICE_GAP;

pub fn prepare(
    episode: &Episode,
    speech: &mut Speech,
    root: &Path,
    warned: &mut Vec<String>,
) -> Result<()> {
    if let Some(src) = &speech.src {
        let text = std::fs::read_to_string(root.join(src))
            .with_context(|| format!("Textdatei fehlt: {src}"))?;
        speech.units = vec![Unit {
            text: text.trim().to_string(),
            gap_after: 0.0,
        }];
    }

    let lang = speech
        .style
        .lang
        .clone()
        .or_else(|| {
            episode
                .voice(&speech.speaker)
                .and_then(|voice| voice.lang.clone())
        })
        .unwrap_or_else(|| episode.lang.clone());

    let mut units = Vec::new();
    for unit in &speech.units {
        let text = pronounce(episode, &lang, &unit.text, warned)?;
        let mode = mode_for(episode, speech, &text)?;
        match mode {
            PrimingMode::Off | PrimingMode::Error => {
                units.push(Unit {
                    text,
                    gap_after: unit.gap_after,
                });
            }
            PrimingMode::Split => {
                let chunks = split_conflicts(episode, speech, &text)?;
                let last = chunks.len().saturating_sub(1);
                for (index, chunk) in chunks.into_iter().enumerate() {
                    units.push(Unit {
                        text: chunk,
                        gap_after: if index == last {
                            unit.gap_after
                        } else {
                            SPLICE_GAP
                        },
                    });
                }
            }
        }
    }
    if units.is_empty() {
        bail!("speech bleibt nach der Aussprache leer");
    }
    log::detail(&format!(
        "speech {} -> {} unit(s)",
        speech.speaker,
        units.len()
    ));
    speech.units = units;
    Ok(())
}

pub fn pronounce(
    episode: &Episode,
    lang: &str,
    text: &str,
    warned: &mut Vec<String>,
) -> Result<String> {
    let mut out = text.to_string();
    for layer in &episode.pronunciation {
        if let Some(layer_lang) = &layer.lang {
            if layer_lang != lang {
                continue;
            }
        }
        for rule in &layer.rules {
            match rule {
                PronRule::Sub { wrong, say } => {
                    let pattern = format!(
                        r"(?i)(^|[^\p{{L}}\p{{N}}_])({})([^\p{{L}}\p{{N}}_]|$)",
                        regex::escape(wrong)
                    );
                    let re = Regex::new(&pattern)?;
                    let hole = format!("${{1}}{say}${{3}}");
                    out = re.replace_all(&out, hole.as_str()).to_string();
                }
                PronRule::Rule {
                    pattern,
                    replace,
                    flags,
                } => {
                    let re = RegexBuilder::new(pattern)
                        .case_insensitive(flags.contains('i'))
                        .build()
                        .with_context(|| {
                            format!("Ausspracheregel ist kein gültiger Ausdruck: {pattern}")
                        })?;
                    out = re.replace_all(&out, replace.as_str()).to_string();
                }
                PronRule::SayAs { interpret, .. } => {
                    let note = format!("say-as wird noch nicht umgesetzt: {interpret}");
                    if !warned.contains(&note) {
                        warned.push(note);
                    }
                }
                PronRule::Protect { .. } => {}
            }
        }
    }
    Ok(out)
}

fn mode_for(episode: &Episode, speech: &Speech, text: &str) -> Result<PrimingMode> {
    for conflict in active_conflicts(episode, text)? {
        let mode = conflict
            .action
            .or(speech.priming)
            .or(episode.priming_block.as_ref().and_then(|p| p.mode))
            .unwrap_or(episode.priming);
        match mode {
            PrimingMode::Off => {}
            PrimingMode::Error => bail!(
                "Priming-Konflikt: \"{}\" und \"{}\" teilen sich eine Syntheseeinheit",
                conflict.a,
                conflict.b
            ),
            PrimingMode::Split => return Ok(PrimingMode::Split),
        }
    }
    Ok(PrimingMode::Off)
}

fn active_conflicts<'a>(episode: &'a Episode, text: &str) -> Result<Vec<&'a Conflict>> {
    let Some(priming) = &episode.priming_block else {
        return Ok(Vec::new());
    };
    let mut active = Vec::new();
    for conflict in &priming.conflicts {
        let a = Regex::new(&conflict.a)
            .with_context(|| format!("Konfliktmuster ist ungültig: {}", conflict.a))?;
        let b = Regex::new(&conflict.b)
            .with_context(|| format!("Konfliktmuster ist ungültig: {}", conflict.b))?;
        if a.is_match(text) && b.is_match(text) {
            active.push(conflict);
        }
    }
    Ok(active)
}

fn split_conflicts(episode: &Episode, speech: &Speech, text: &str) -> Result<Vec<String>> {
    let _ = speech;
    let sentences = sentences(text);
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    for sentence in sentences {
        if has_conflict(episode, &sentence)? {
            bail!("Priming-Konflikt innerhalb eines Satzes: {sentence}");
        }
        let candidate = if current.is_empty() {
            sentence.clone()
        } else {
            format!("{current} {sentence}")
        };
        if !current.is_empty() && has_conflict(episode, &candidate)? {
            chunks.push(current);
            current = sentence;
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    Ok(chunks)
}

fn has_conflict(episode: &Episode, text: &str) -> Result<bool> {
    Ok(!active_conflicts(episode, text)?.is_empty())
}

fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?') {
            if let Some(next) = chars.peek() {
                if next.is_whitespace() {
                    out.push(current.trim().to_string());
                    current.clear();
                }
            }
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out.retain(|sentence| !sentence.is_empty());
    if out.is_empty() {
        out.push(text.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::sentences;

    #[test]
    fn splits_sentences() {
        let parts = sentences("One. Two! Three?");
        assert_eq!(parts, vec!["One.", "Two!", "Three?"]);
    }

    #[test]
    fn keeps_abbreviations_together() {
        let parts = sentences("Dr. Alvarez counted 42 doors. Then he left.");
        assert_eq!(
            parts,
            vec!["Dr.", "Alvarez counted 42 doors.", "Then he left."]
        );
    }
}

#[cfg(test)]
mod pron_tests {
    use super::*;
    use crate::parse::parse_episode;

    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-01-01" lang="de">
  <show name="T"/>
  <voices><voice id="h" provider="silent" model="m" name="n"/></voices>
  <pronunciation lang="de"><sub match="CSU" say="Cä Es U"/></pronunciation>
  <timeline><seq><speech speaker="h">Die CSU tagt.</speech></seq></timeline>
  <outputs><output file="o.wav" container="wav" codec="pcm" chapters="false" artwork="false"/></outputs>
</episode>
"#;

    #[test]
    fn applies_substitution() {
        let episode = parse_episode(DOC).unwrap();
        let mut warned = Vec::new();
        let out = pronounce(&episode, "de", "Die CSU tagt.", &mut warned).unwrap();
        assert_eq!(out, "Die Cä Es U tagt.");
    }
}
