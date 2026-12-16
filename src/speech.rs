use std::path::Path;

use anyhow::{Context, Result, bail};
use regex::{Regex, RegexBuilder};

use crate::log;
use crate::model::*;
use crate::parse::SPLICE_GAP;

pub fn prepare(
    episode: &Episode,
    speech: &mut Speech,
    root: &Path,
    warned: &mut Vec<String>,
) -> Result<()> {
    if let Some(src) = &speech.src {
        let text = std::fs::read_to_string(root.join(src))
            .with_context(|| format!("text file is missing: {src}"))?;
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

    let rules = Rules::compile(episode)?;
    let mut units = Vec::new();
    for unit in &speech.units {
        let text = rules.pronounce(&lang, &unit.text, warned);
        let mode = rules.mode_for(speech, &text)?;
        match mode {
            PrimingMode::Off | PrimingMode::Error => {
                units.push(Unit {
                    text,
                    gap_after: unit.gap_after,
                });
            }
            PrimingMode::Split => {
                let chunks = rules.split_conflicts(&text)?;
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
        bail!("speech is empty after pronunciation");
    }
    log::detail(&format!(
        "speech {} -> {} unit(s)",
        speech.speaker,
        units.len()
    ));
    speech.units = units;
    Ok(())
}

enum CompiledRule<'a> {
    Sub { re: Regex, hole: String },
    Rule { re: Regex, replace: &'a str },
    SayAs { interpret: &'a str },
}

struct CompiledLayer<'a> {
    lang: Option<&'a str>,
    rules: Vec<CompiledRule<'a>>,
}

struct CompiledConflict<'a> {
    conflict: &'a Conflict,
    a: Regex,
    b: Regex,
}

pub struct Rules<'a> {
    episode: &'a Episode,
    layers: Vec<CompiledLayer<'a>>,
    conflicts: Vec<CompiledConflict<'a>>,
}

impl<'a> Rules<'a> {
    pub fn compile(episode: &'a Episode) -> Result<Self> {
        let mut layers = Vec::new();
        for layer in &episode.pronunciation {
            let mut rules = Vec::new();
            for rule in &layer.rules {
                match rule {
                    PronRule::Sub { wrong, say } => {
                        let pattern = format!(
                            r"(?i)(^|[^\p{{L}}\p{{N}}_])({})([^\p{{L}}\p{{N}}_]|$)",
                            regex::escape(wrong)
                        );
                        let re = Regex::new(&pattern)?;
                        let hole = format!("${{1}}{say}${{3}}");
                        rules.push(CompiledRule::Sub { re, hole });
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
                                format!("pronunciation rule is not a valid expression: {pattern}")
                            })?;
                        rules.push(CompiledRule::Rule {
                            re,
                            replace: replace.as_str(),
                        });
                    }
                    PronRule::SayAs { interpret } => {
                        rules.push(CompiledRule::SayAs {
                            interpret: interpret.as_str(),
                        });
                    }
                    PronRule::Protect { .. } => {}
                }
            }
            layers.push(CompiledLayer {
                lang: layer.lang.as_deref(),
                rules,
            });
        }
        let mut conflicts = Vec::new();
        if let Some(priming) = &episode.priming_block {
            for conflict in &priming.conflicts {
                let a = Regex::new(&conflict.a)
                    .with_context(|| format!("conflict pattern is invalid: {}", conflict.a))?;
                let b = Regex::new(&conflict.b)
                    .with_context(|| format!("conflict pattern is invalid: {}", conflict.b))?;
                conflicts.push(CompiledConflict { conflict, a, b });
            }
        }
        Ok(Self {
            episode,
            layers,
            conflicts,
        })
    }

    pub fn pronounce(&self, lang: &str, text: &str, warned: &mut Vec<String>) -> String {
        let mut out = text.to_string();
        for layer in &self.layers {
            if let Some(layer_lang) = layer.lang
                && layer_lang != lang
            {
                continue;
            }
            for rule in &layer.rules {
                match rule {
                    CompiledRule::Sub { re, hole } => {
                        out = re.replace_all(&out, hole.as_str()).to_string();
                    }
                    CompiledRule::Rule { re, replace } => {
                        out = re.replace_all(&out, *replace).to_string();
                    }
                    CompiledRule::SayAs { interpret } => {
                        let note = format!("say-as is not implemented yet: {interpret}");
                        if !warned.contains(&note) {
                            warned.push(note);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn mode_for(&self, speech: &Speech, text: &str) -> Result<PrimingMode> {
        for conflict in self.active_conflicts(text) {
            let mode = conflict
                .action
                .or(speech.priming)
                .or(self.episode.priming_block.as_ref().and_then(|p| p.mode))
                .unwrap_or(self.episode.priming);
            match mode {
                PrimingMode::Off => {}
                PrimingMode::Error => bail!(
                    "priming conflict: \"{}\" and \"{}\" share a synthesis unit",
                    conflict.a,
                    conflict.b
                ),
                PrimingMode::Split => return Ok(PrimingMode::Split),
            }
        }
        Ok(PrimingMode::Off)
    }

    pub fn split_conflicts(&self, text: &str) -> Result<Vec<String>> {
        let sentences = sentences(text);
        let mut chunks: Vec<String> = Vec::new();
        let mut current = String::new();
        for sentence in sentences {
            if self.has_conflict(&sentence) {
                bail!("priming conflict within a sentence: {sentence}");
            }
            let candidate = if current.is_empty() {
                sentence.clone()
            } else {
                format!("{current} {sentence}")
            };
            if !current.is_empty() && self.has_conflict(&candidate) {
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

    fn active_conflicts(&self, text: &str) -> Vec<&'a Conflict> {
        self.conflicts
            .iter()
            .filter(|conflict| conflict.a.is_match(text) && conflict.b.is_match(text))
            .map(|conflict| conflict.conflict)
            .collect()
    }

    fn has_conflict(&self, text: &str) -> bool {
        self.conflicts
            .iter()
            .any(|conflict| conflict.a.is_match(text) && conflict.b.is_match(text))
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn pronounce(
    episode: &Episode,
    lang: &str,
    text: &str,
    warned: &mut Vec<String>,
) -> Result<String> {
    let rules = Rules::compile(episode)?;
    Ok(rules.pronounce(lang, text, warned))
}

fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?')
            && let Some(next) = chars.peek()
            && next.is_whitespace()
        {
            out.push(current.trim().to_string());
            current.clear();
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

    const PRIMING_DOC: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-01-01" lang="de">
  <show name="T"/>
  <voices><voice id="h" provider="silent" model="m" name="n"/></voices>
  <priming><conflict a="CSU" b="CDU"/></priming>
  <timeline><seq><speech speaker="h">Die CSU und die CDU tagen.</speech></seq></timeline>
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

    #[test]
    fn rules_detect_priming_conflict() -> Result<()> {
        let episode = parse_episode(PRIMING_DOC).unwrap();
        let Node::Seq(container) = &episode.timeline else {
            panic!()
        };
        let Node::Speech(speech) = &container.children[0] else {
            panic!()
        };
        let rules = Rules::compile(&episode)?;
        let error = rules
            .mode_for(speech, "Die CSU und die CDU tagen.")
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("priming conflict"), "{error}");

        let split = PRIMING_DOC.replace("<priming>", "<priming mode=\"split\">");
        let episode = parse_episode(&split).unwrap();
        let Node::Seq(container) = &episode.timeline else {
            panic!()
        };
        let Node::Speech(speech) = &container.children[0] else {
            panic!()
        };
        let rules = Rules::compile(&episode)?;
        assert_eq!(
            rules.mode_for(speech, "Die CSU und die CDU tagen.")?,
            PrimingMode::Split
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_conflict_pattern() {
        let broken = PRIMING_DOC.replace(
            r#"<conflict a="CSU" b="CDU"/>"#,
            r#"<conflict a="(" b="x"/>"#,
        );
        let episode = parse_episode(&broken).unwrap();
        let error = Rules::compile(&episode).err().unwrap().to_string();
        assert!(error.contains("conflict pattern is invalid"), "{error}");
    }
}
