//! Bill of materials: every asset in a document with its credits.

use anyhow::Result;
use serde::Serialize;

use crate::image;
use crate::model::{Artwork, Episode, Node, Role};
use crate::tts::config::Providers;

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
    /// Prompt of a generated (`src="auto"`) cover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Model of a generated (`src="auto"`) cover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

pub fn build(episode: &Episode, providers: &Providers) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(file) = &episode.show.artwork {
        let variant = Artwork::parse(file);
        entries.push(Entry {
            kind: "artwork",
            context: match variant {
                Some(Artwork::Card) => "show · generated card".to_string(),
                Some(Artwork::Auto) => "show · generated".to_string(),
                None => "show".to_string(),
            },
            file: file.clone(),
            credit: episode.show.artwork_credit.clone(),
            copyright: episode.show.artwork_copyright.clone(),
            source: episode.show.artwork_source.clone(),
            prompt: match variant {
                Some(Artwork::Auto) => episode.show.artwork_prompt.clone(),
                _ => None,
            },
            model: match variant {
                Some(Artwork::Auto) => image::model_label(&episode.show),
                _ => None,
            },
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
                prompt: None,
                model: None,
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
            prompt: None,
            model: None,
        }),
        Node::Bed(bed) => entries.push(Entry {
            kind: "bed",
            context: "timeline".to_string(),
            file: bed.src.clone(),
            credit: bed.credit.clone(),
            copyright: bed.copyright.clone(),
            source: bed.source.clone(),
            prompt: None,
            model: None,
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
                    prompt: None,
                    model: None,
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
        "| Kind | Where | File | Credit | Copyright | Source | Prompt | Model |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for entry in entries {
        out.push_str(&format!(
            "| {} | {} | `{}` | {} | {} | {} | {} | {} |\n",
            entry.kind,
            escape(&entry.context),
            escape(&entry.file),
            escape(entry.credit.as_deref().unwrap_or("")),
            escape(entry.copyright.as_deref().unwrap_or("")),
            escape(entry.source.as_deref().unwrap_or("")),
            escape(entry.prompt.as_deref().unwrap_or("")),
            escape(entry.model.as_deref().unwrap_or("")),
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
        let entries = build(&episode, &Providers::default());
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

    #[test]
    fn generated_covers_are_reported_with_their_variant() {
        let auto = DOC.replace(
            r#"<artwork src="art.png" credit="Cover by A" copyright="CC BY 4.0"/>"#,
            r#"<artwork src="auto" prompt="two microphones" model="gpt-image-2.5-flare" provider="openai"/>"#,
        );
        let entries = build(&parse_episode(&auto).unwrap(), &Providers::default());
        let artwork = entries.iter().find(|e| e.kind == "artwork").unwrap();
        assert!(artwork.context.contains("generated"), "{}", artwork.context);
        assert_eq!(artwork.file, "auto");
        assert_eq!(artwork.prompt.as_deref(), Some("two microphones"));
        assert_eq!(artwork.model.as_deref(), Some("gpt-image-2.5-flare"));
        assert!(artwork.credit.is_none());

        let gemini = DOC.replace(
            r#"<artwork src="art.png" credit="Cover by A" copyright="CC BY 4.0"/>"#,
            r#"<artwork src="auto" prompt="x" provider="gemini" model="gemini-nano-banana-3"/>"#,
        );
        let entries = build(&parse_episode(&gemini).unwrap(), &Providers::default());
        let artwork = entries.iter().find(|e| e.kind == "artwork").unwrap();
        assert_eq!(artwork.model.as_deref(), Some("gemini-nano-banana-3"));

        // The model is what the document names, whatever the provider is.
        let alias = DOC.replace(
            r#"<artwork src="art.png" credit="Cover by A" copyright="CC BY 4.0"/>"#,
            r#"<artwork src="auto" prompt="x" provider="haus" model="custom-model"/>"#,
        );
        let providers =
            Providers::from_toml("[providers.haus]\nkind = \"gemini\"\n", &|_| None).unwrap();
        let entries = build(&parse_episode(&alias).unwrap(), &providers);
        let artwork = entries.iter().find(|e| e.kind == "artwork").unwrap();
        assert_eq!(artwork.model.as_deref(), Some("custom-model"));

        let card = DOC.replace(
            r#"<artwork src="art.png" credit="Cover by A" copyright="CC BY 4.0"/>"#,
            r#"<artwork src="card" credit="Cover generated by talkmaster"/>"#,
        );
        let entries = build(&parse_episode(&card).unwrap(), &Providers::default());
        let artwork = entries.iter().find(|e| e.kind == "artwork").unwrap();
        assert!(
            artwork.context.contains("generated card"),
            "{}",
            artwork.context
        );
        assert_eq!(artwork.file, "card");
        assert!(artwork.prompt.is_none());
        assert!(artwork.model.is_none());
        assert_eq!(
            artwork.credit.as_deref(),
            Some("Cover generated by talkmaster")
        );
    }
}
