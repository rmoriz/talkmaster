//! Bill of materials: every asset in a document with its credits.

use anyhow::Result;
use serde::Serialize;

use crate::model::{Episode, Node, Role};

#[derive(Debug, Serialize)]
pub struct Entry {
    pub kind: &'static str,
    pub context: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

pub fn build(episode: &Episode) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(file) = &episode.show.artwork {
        entries.push(Entry {
            kind: "artwork",
            context: "show".to_string(),
            file: file.clone(),
            credit: episode.show.artwork_credit.clone(),
            copyright: episode.show.artwork_copyright.clone(),
            source: episode.show.artwork_source.clone(),
        });
    }
    for pool in &episode.pools {
        for item in &pool.items {
            entries.push(Entry {
                kind: "sound",
                context: format!("pool {}", pool.id),
                file: item.src.clone(),
                credit: item.credit.clone().or_else(|| pool.credit.clone()),
                copyright: item.copyright.clone().or_else(|| pool.copyright.clone()),
                source: item.source.clone().or_else(|| pool.source.clone()),
            });
        }
    }
    walk(&episode.timeline, &mut entries);
    entries
}

fn walk(node: &Node, entries: &mut Vec<Entry>) {
    match node {
        Node::Audio(audio) => entries.push(Entry {
            kind: match audio.role {
                Role::Voice => "voice",
                Role::Music => "music",
                Role::Sfx => "sfx",
            },
            context: "timeline".to_string(),
            file: audio.src.clone(),
            credit: audio.credit.clone(),
            copyright: audio.copyright.clone(),
            source: audio.source.clone(),
        }),
        Node::Bed(bed) => entries.push(Entry {
            kind: "bed",
            context: "timeline".to_string(),
            file: bed.src.clone(),
            credit: bed.credit.clone(),
            copyright: bed.copyright.clone(),
            source: bed.source.clone(),
        }),
        Node::Chapter(chapter) => {
            if let Some(image) = &chapter.img {
                entries.push(Entry {
                    kind: "chapter-image",
                    context: chapter.title.clone(),
                    file: image.clone(),
                    credit: chapter.img_credit.clone(),
                    copyright: chapter.img_copyright.clone(),
                    source: chapter.img_source.clone(),
                });
            }
        }
        Node::Seq(container) | Node::Par(container) => {
            for child in &container.children {
                walk(child, entries);
            }
        }
        Node::Ad(ad) => {
            for child in &ad.children {
                walk(child, entries);
            }
        }
        _ => {}
    }
}

pub fn markdown(entries: &[Entry]) -> String {
    let mut out = String::from(
        "| Kind | Where | File | Credit | Copyright | Source |\n| --- | --- | --- | --- | --- | --- |\n",
    );
    for entry in entries {
        out.push_str(&format!(
            "| {} | {} | `{}` | {} | {} | {} |\n",
            entry.kind,
            escape(&entry.context),
            escape(&entry.file),
            escape(entry.credit.as_deref().unwrap_or("")),
            escape(entry.copyright.as_deref().unwrap_or("")),
            escape(entry.source.as_deref().unwrap_or("")),
        ));
    }
    out
}

pub fn json(entries: &[Entry]) -> Result<String> {
    Ok(serde_json::to_string_pretty(entries)?)
}

fn escape(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_episode;

    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-01-01" lang="en">
  <show name="BOM">
    <artwork src="art.png" credit="Cover by A" copyright="CC BY 4.0"/>
  </show>
  <voices><voice id="h" provider="silent" model="m" name="n"/></voices>
  <sounds>
    <pool id="sting" credit="Pool credit" copyright="Pool rights">
      <audio src="a.wav" role="music"/>
      <audio src="b.wav" role="music" credit="Item credit"/>
    </pool>
  </sounds>
  <timeline>
    <seq>
      <chapter title="One" img="one.png" img-credit="Photo by B"/>
      <speech speaker="h">Hello.</speech>
      <separator pool="sting"/>
    </seq>
  </timeline>
  <outputs><output file="o.wav" container="wav" codec="pcm" chapters="false" artwork="false"/></outputs>
</episode>
"#;

    #[test]
    fn lists_assets_and_resolves_pool_credits() {
        let episode = parse_episode(DOC).unwrap();
        let entries = build(&episode);
        let artwork = entries.iter().find(|e| e.kind == "artwork").unwrap();
        assert_eq!(artwork.credit.as_deref(), Some("Cover by A"));
        let first = entries.iter().find(|e| e.file == "a.wav").unwrap();
        assert_eq!(first.credit.as_deref(), Some("Pool credit"));
        let second = entries.iter().find(|e| e.file == "b.wav").unwrap();
        assert_eq!(second.credit.as_deref(), Some("Item credit"));
        assert_eq!(second.copyright.as_deref(), Some("Pool rights"));
        assert!(
            entries
                .iter()
                .any(|e| e.kind == "chapter-image" && e.credit.as_deref() == Some("Photo by B"))
        );
    }
}
