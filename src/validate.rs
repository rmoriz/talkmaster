use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use regex::RegexBuilder;

use crate::model::*;
use crate::tts::config::Providers;

pub fn validate(episode: &Episode, root: &Path, providers: &Providers) -> Result<()> {
    let mut ids: HashSet<String> = HashSet::new();
    for voice in &episode.voices {
        if !ids.insert(voice.id.clone()) {
            bail!("duplicate id: {}", voice.id);
        }
    }
    for pool in &episode.pools {
        if !ids.insert(pool.id.clone()) {
            bail!("duplicate id: {}", pool.id);
        }
        for item in &pool.items {
            if let Some(id) = &item.timing.id {
                if !ids.insert(id.clone()) {
                    bail!("duplicate id: {id}");
                }
            }
        }
    }
    collect_ids(&episode.timeline, &mut ids)?;

    check_nodes(episode, &episode.timeline, &ids, root)?;
    check_pronunciation(episode)?;
    check_outputs(episode, root)?;
    check_date(&episode.date)?;
    check_show_paths(episode, root, providers)?;
    Ok(())
}

fn collect_ids(node: &Node, ids: &mut HashSet<String>) -> Result<()> {
    if let Some(id) = node.id() {
        if !ids.insert(id.to_string()) {
            bail!("duplicate id: {id}");
        }
    }
    for child in children(node) {
        collect_ids(child, ids)?;
    }
    Ok(())
}

fn children(node: &Node) -> &[Node] {
    match node {
        Node::Seq(c) | Node::Par(c) => &c.children,
        Node::Ad(a) => &a.children,
        _ => &[],
    }
}

fn check_nodes(episode: &Episode, node: &Node, ids: &HashSet<String>, root: &Path) -> Result<()> {
    check_timing(episode, node, ids)?;
    match node {
        Node::Speech(speech) => {
            if episode.voice(&speech.speaker).is_none() {
                bail!("speech uses an unknown voice: {}", speech.speaker);
            }
            if speech.units.is_empty() && speech.src.is_none() {
                bail!("speech without text");
            }
            if let Some(src) = &speech.src {
                asset(root, src)?;
            }
        }
        Node::Audio(audio) => {
            asset(root, &audio.src)?;
            if let Some((start, end)) = audio.trim {
                if end <= start {
                    bail!("trim ends before its start: {}", audio.src);
                }
            }
        }
        Node::Bed(bed) => {
            let path = asset(root, &bed.src)?;
            if bed.loop_ && duration_of(&path)? <= 0.0 {
                bail!("<bed loop=\"true\"> with an empty file: {}", bed.src);
            }
        }
        Node::Separator(sep) => {
            if episode.pool(&sep.pool).is_none() {
                bail!("separator refers to an unknown pool: {}", sep.pool);
            }
        }
        Node::Chapter(chapter) => {
            if let Some(img) = &chapter.img {
                if !img.starts_with("http://") && !img.starts_with("https://") {
                    asset(root, img)?;
                }
            }
        }
        Node::Par(container) => {
            if let Some(Ends::Id(id)) = &container.endsync {
                if !container
                    .children
                    .iter()
                    .any(|child| child.id() == Some(id))
                {
                    bail!("endsync names no child: {id}");
                }
            }
        }
        _ => {}
    }
    for child in children(node) {
        check_nodes(episode, child, ids, root)?;
    }
    Ok(())
}

fn check_timing(_episode: &Episode, node: &Node, ids: &HashSet<String>) -> Result<()> {
    let timing = node.timing();
    for reference in [&timing.begin, &timing.end].into_iter().flatten() {
        if let TimeRef::Anchor { id, .. } = reference {
            if !ids.contains(id) {
                bail!("timing refers to an unknown id: {id}");
            }
        }
    }
    Ok(())
}

fn check_pronunciation(episode: &Episode) -> Result<()> {
    let mut protects = Vec::new();
    for layer in &episode.pronunciation {
        for rule in &layer.rules {
            if let PronRule::Protect { term } = rule {
                protects.push(term.clone());
            }
        }
    }
    for layer in &episode.pronunciation {
        for rule in &layer.rules {
            let (pattern, kind) = match rule {
                PronRule::Sub { wrong, .. } => (
                    format!(
                        r"(?i)(^|[^\p{{L}}\p{{N}}_])({})([^\p{{L}}\p{{N}}_]|$)",
                        regex::escape(wrong)
                    ),
                    "sub",
                ),
                PronRule::Rule { pattern, .. } => (pattern.clone(), "rule"),
                PronRule::SayAs { .. } | PronRule::Protect { .. } => continue,
            };
            let re = RegexBuilder::new(&pattern)
                .case_insensitive(
                    kind == "rule"
                        && matches!(rule, PronRule::Rule { flags, .. } if flags.contains('i')),
                )
                .build()
                .with_context(|| {
                    format!("pronunciation rule is not a valid expression: {pattern}")
                })?;
            for term in &protects {
                if re.is_match(term) {
                    bail!("pronunciation rule matches a protected term: {term}");
                }
            }
        }
    }
    Ok(())
}

fn check_outputs(episode: &Episode, root: &Path) -> Result<()> {
    let mut seen = HashSet::new();
    let mut assets = HashSet::new();
    collect_assets(episode, &mut assets);
    for output in &episode.outputs {
        relative(&output.file)?;
        if !seen.insert(output.file.clone()) {
            bail!("duplicate output file: {}", output.file);
        }
        if assets.contains(&output.file) {
            bail!("output file overwrites a source: {}", output.file);
        }
        if !output.codec.fits(output.container) {
            bail!(
                "codec {:?} does not fit container {:?}: {}",
                output.codec,
                output.container,
                output.file
            );
        }
        if output.bitrate.is_some() && !output.codec.lossy() {
            bail!("bitrate on a lossless output: {}", output.file);
        }
        if output.video.is_some() && output.container != FileFormat::Mp4 {
            bail!("video only in mp4: {}", output.file);
        }
        if output.video.is_some() {
            // S28: a video output needs an image of its own or the show artwork.
            // A generated cover satisfies it without a file existing yet.
            let image = output
                .image
                .as_deref()
                .or(episode.show.artwork.as_deref())
                .with_context(|| {
                    format!("video without an image (image or artwork): {}", output.file)
                })?;
            match &output.image {
                Some(explicit) => {
                    check_output_image(explicit, &output.file)?;
                    asset(root, explicit)?;
                }
                None if Artwork::parse(image).is_none() => {
                    asset(root, image)?;
                }
                None => {}
            }
        } else if let Some(image) = &output.image {
            check_output_image(image, &output.file)?;
            asset(root, image)?;
        }
        let _ = root;
    }
    Ok(())
}

fn collect_assets(episode: &Episode, out: &mut HashSet<String>) {
    for pool in &episode.pools {
        for item in &pool.items {
            out.insert(item.src.clone());
        }
    }
    collect_node_assets(&episode.timeline, out);
}

fn collect_node_assets(node: &Node, out: &mut HashSet<String>) {
    match node {
        Node::Audio(audio) => {
            out.insert(audio.src.clone());
        }
        Node::Bed(bed) => {
            out.insert(bed.src.clone());
        }
        Node::Speech(speech) => {
            if let Some(src) = &speech.src {
                out.insert(src.clone());
            }
        }
        _ => {}
    }
    for child in children(node) {
        collect_node_assets(child, out);
    }
}

fn check_show_paths(episode: &Episode, root: &Path, providers: &Providers) -> Result<()> {
    let show = &episode.show;
    if let Some(artwork) = &show.artwork {
        match Artwork::parse(artwork) {
            Some(Artwork::Card) => {
                if show.artwork_prompt.is_some() {
                    bail!("artwork src=\"card\" takes no prompt");
                }
                if show.artwork_provider.is_some() || show.artwork_model.is_some() {
                    bail!("artwork src=\"card\" takes no provider or model");
                }
                if let Some(color) = &show.artwork_color {
                    check_color(color)?;
                }
                // A card is drawn locally, but it needs a readable system font.
                crate::image::check_card()?;
            }
            Some(Artwork::Auto) => {
                if show.artwork_color.is_some() {
                    bail!("artwork src=\"auto\" takes no color");
                }
                let prompt = show.artwork_prompt.as_deref().unwrap_or("").trim();
                if prompt.is_empty() {
                    bail!("artwork src=\"auto\" needs a prompt");
                }
                let model = show.artwork_model.as_deref().unwrap_or("").trim();
                if model.is_empty() {
                    bail!("artwork src=\"auto\" needs a model");
                }
                let provider = show.artwork_provider.as_deref().unwrap_or("").trim();
                if provider.is_empty() {
                    bail!("artwork src=\"auto\" needs a provider");
                }
                crate::image::check_provider(providers, provider)?;
            }
            None => {
                if show.artwork_prompt.is_some()
                    || show.artwork_provider.is_some()
                    || show.artwork_model.is_some()
                    || show.artwork_color.is_some()
                {
                    bail!(
                        "artwork: prompt, provider, model and color only work with src=\"card\" or src=\"auto\""
                    );
                }
                asset(root, artwork)?;
            }
        }
    }
    Ok(())
}

/// A generated cover lives on the show, not on an output: `image="card"` would
/// otherwise surface as a missing file called `card`.
fn check_output_image(value: &str, output: &str) -> Result<()> {
    if Artwork::parse(value).is_some() {
        bail!(
            "output image: generated covers belong on the show artwork, not on image (card, auto): {output}"
        );
    }
    Ok(())
}

/// A card background is exactly `#rrggbb`.
fn check_color(value: &str) -> Result<()> {
    let hex = value.trim().strip_prefix('#');
    if hex.is_none_or(|hex| hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())) {
        bail!("artwork color is not #rrggbb: {value}");
    }
    Ok(())
}

fn asset(root: &Path, value: &str) -> Result<PathBuf> {
    let candidate = relative(value)?;
    let joined = root.join(&candidate);
    let canonical = joined
        .canonicalize()
        .with_context(|| format!("file is missing: {value}"))?;
    if !canonical.starts_with(root) {
        bail!("path leaves the directory: {value}");
    }
    if !canonical.is_file() {
        bail!("not a regular file: {value}");
    }
    Ok(canonical)
}

/// Duration in seconds, used where a rule needs to look inside the file.
fn duration_of(path: &Path) -> Result<f64> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .context("ffprobe cannot be executed")?;
    if !output.status.success() {
        bail!(
            "ffprobe fails for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0.0))
}

fn relative(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() {
        bail!("absolute path: {value}");
    }
    if path.components().any(|part| part == Component::ParentDir) {
        bail!("path with ..: {value}");
    }
    Ok(path.to_path_buf())
}

fn check_date(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        bail!("date is not YYYY-MM-DD: {value}");
    }
    let year: i32 = value[0..4].parse().context("date: year")?;
    let month: u32 = value[5..7].parse().context("date: month")?;
    let day: u32 = value[8..10].parse().context("date: day")?;
    if !(1..=12).contains(&month) {
        bail!("date: month outside 1..12: {value}");
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!(),
    };
    if day < 1 || day > days {
        bail!("date: day outside the month: {value}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-01-12" lang="en">
  <show name="Minimal"><artwork src="cover.png"/></show>
  <voices>
    <voice id="host" provider="silent" model="m" name="n"/>
  </voices>
  <timeline>
    <seq>
      <speech speaker="host">Hello.</speech>
    </seq>
  </timeline>
  <outputs>
    <output file="out.mp4" container="mp4" codec="aac" video="1080x1920" chapters="false"/>
  </outputs>
</episode>
"#;

    fn document() -> crate::model::Episode {
        crate::parse::parse_episode(DOCUMENT).unwrap()
    }

    fn root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("talkmaster-validate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let _ = std::fs::write(root.join("cover.png"), b"not really a png");
        root.canonicalize().unwrap_or(root)
    }

    #[test]
    fn accepts_a_video_output_that_falls_back_to_the_show_artwork() {
        validate(&document(), &root(), &Providers::default()).unwrap();
    }

    #[test]
    fn rejects_video_on_a_wav_output() {
        let broken = DOCUMENT.replace(
            r#"<output file="out.mp4" container="mp4" codec="aac" video="1080x1920" chapters="false"/>"#,
            r#"<output file="out.wav" container="wav" codec="pcm" video="1080x1920"/>"#,
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("video only in mp4"), "{error}");
    }

    #[test]
    fn rejects_a_video_output_without_any_image() {
        let broken = DOCUMENT.replace("<artwork src=\"cover.png\"/>", "");
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("video without an image"), "{error}");
    }

    #[test]
    fn generated_covers_satisfy_the_video_rule_without_a_file() {
        for artwork in [
            r#"<artwork src="card"/>"#,
            r#"<artwork src="auto" prompt="two microphones" model="gpt-image-2.5-flare" provider="openai"/>"#,
        ] {
            let document = DOCUMENT.replace("<artwork src=\"cover.png\"/>", artwork);
            validate(
                &crate::parse::parse_episode(&document).unwrap(),
                &root(),
                &Providers::default(),
            )
            .unwrap_or_else(|error| panic!("{artwork}: {error}"));
        }
    }

    #[test]
    fn auto_needs_a_model_because_names_change() {
        let broken = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r#"<artwork src="auto" prompt="x"/>"#,
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("needs a model"), "{error}");
    }

    #[test]
    fn auto_needs_a_provider_as_well() {
        let broken = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r#"<artwork src="auto" prompt="x" model="m"/>"#,
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("needs a provider"), "{error}");
    }

    #[test]
    fn auto_needs_a_prompt_of_its_own() {
        for artwork in [
            r#"<artwork src="auto"/>"#,
            r#"<artwork src="auto" prompt="   "/>"#,
        ] {
            let broken = DOCUMENT.replace("<artwork src=\"cover.png\"/>", artwork);
            let error = validate(
                &crate::parse::parse_episode(&broken).unwrap(),
                &root(),
                &Providers::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("needs a prompt"), "{artwork}: {error}");
        }
    }

    #[test]
    fn card_rejects_prompt_provider_and_model() {
        for attribute in ["prompt=\"x\"", "provider=\"openai\"", "model=\"m\""] {
            let broken = DOCUMENT.replace(
                "<artwork src=\"cover.png\"/>",
                &format!("<artwork src=\"card\" {attribute}/>"),
            );
            let error = validate(
                &crate::parse::parse_episode(&broken).unwrap(),
                &root(),
                &Providers::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("card"), "{attribute}: {error}");
        }
    }

    #[test]
    fn auto_rejects_a_card_colour() {
        let broken = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r##"<artwork src="auto" prompt="x" color="#80C460"/>"##,
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("color"), "{error}");
    }

    #[test]
    fn a_card_colour_is_exactly_rrggbb() {
        for colour in ["red", "#12345", "#1234567", "#gggggg", ""] {
            let broken = DOCUMENT.replace(
                "<artwork src=\"cover.png\"/>",
                &format!("<artwork src=\"card\" color=\"{colour}\"/>"),
            );
            let error = validate(
                &crate::parse::parse_episode(&broken).unwrap(),
                &root(),
                &Providers::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("#rrggbb"), "{colour}: {error}");
        }
        let good = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r##"<artwork src="card" color="#1D2A35"/>"##,
        );
        validate(
            &crate::parse::parse_episode(&good).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap();
    }

    #[test]
    fn a_file_artwork_still_needs_its_file() {
        let broken = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            "<artwork src=\"missing.png\"/>",
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("file is missing"), "{error}");
    }

    #[test]
    fn an_image_kind_that_cannot_generate_is_rejected_without_a_key() {
        let broken = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r#"<artwork src="auto" prompt="x" provider="silent" model="m"/>"#,
        );
        let error = validate(
            &crate::parse::parse_episode(&broken).unwrap(),
            &root(),
            &Providers::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("silent"), "{error}");
        assert!(error.contains("cannot generate images"), "{error}");
    }

    #[test]
    fn an_alias_resolves_through_the_registry_and_unknown_names_are_rejected() {
        let alias = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r#"<artwork src="auto" prompt="x" provider="home" model="m"/>"#,
        );
        let providers =
            Providers::from_toml("[providers.home]\nkind = \"gemini\"\n", &|_| None).unwrap();
        validate(
            &crate::parse::parse_episode(&alias).unwrap(),
            &root(),
            &providers,
        )
        .unwrap();

        let typo = DOCUMENT.replace(
            "<artwork src=\"cover.png\"/>",
            r#"<artwork src="auto" prompt="x" provider="openaii" model="m"/>"#,
        );
        let error = validate(
            &crate::parse::parse_episode(&typo).unwrap(),
            &root(),
            &providers,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("unknown artwork provider"), "{error}");
        assert!(error.contains("openaii"), "{error}");
    }

    #[test]
    fn a_generated_cover_belongs_on_the_show_not_on_an_output() {
        for image in ["card", "auto"] {
            let broken = DOCUMENT.replace(
                "<artwork src=\"cover.png\"/>",
                "<artwork src=\"auto\" prompt=\"x\"/>",
            )
            .replace(
                r#"<output file="out.mp4" container="mp4" codec="aac" video="1080x1920" chapters="false"/>"#,
                &format!(
                    r#"<output file="out.mp4" container="mp4" codec="aac" video="1080x1920" image="{image}" chapters="false"/>"#
                ),
            );
            let error = validate(
                &crate::parse::parse_episode(&broken).unwrap(),
                &root(),
                &Providers::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("show artwork"), "{image}: {error}");
        }
    }
}
