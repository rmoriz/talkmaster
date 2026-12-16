use anyhow::{Context, Result, bail};
use roxmltree::Document;
use sha2::{Digest, Sha256};

use crate::model::*;
use crate::xml::*;

pub const NS: &str = "urn:podml:1";
pub const SPLICE_GAP: f64 = 0.15;

pub fn parse_episode(source: &str) -> Result<Episode> {
    let doc = Document::parse(source).context("XML is not well-formed")?;
    let root = doc.root_element();
    if root.tag_name().name() != "episode" {
        bail!(
            "root element is <{}>, expected <episode>",
            root.tag_name().name()
        );
    }
    if root.tag_name().namespace() != Some(NS) {
        bail!("namespace is missing or is not {NS}");
    }
    forbid_attrs(root, &["version", "date", "lang", "priming", "seed"])?;
    if root.attribute("version") != Some("1") {
        bail!("version must be \"1\"");
    }

    let date = required(root, "date")?;
    let lang = required(root, "lang")?;
    let priming = mode_opt(root.attribute("priming"))?.unwrap_or(PrimingMode::Error);
    let seed = match root.attribute("seed") {
        Some(value) => value.parse::<i64>().context("seed is not an integer")?,
        None => {
            let mut hasher = Sha256::new();
            hasher.update(source.as_bytes());
            let digest = hasher.finalize();
            i64::from_be_bytes(digest[..8].try_into().unwrap())
        }
    };

    let mut show = None;
    let mut title = None;
    let mut shownotes = None;
    let mut voices = None;
    let mut pools = None;
    let mut pronunciation = Vec::new();
    let mut priming_block = None;
    let mut mix = None;
    let mut postproduction = None;
    let mut timeline = None;
    let mut outputs = None;

    let mut last = 0usize;
    let mut seen: Vec<usize> = Vec::new();
    for child in elements(root) {
        let name = child.tag_name().name();
        let position = match name {
            "show" => 0,
            "title" => 1,
            "description" => 2,
            "shownotes" => 3,
            "voices" => 4,
            "sounds" => 5,
            "pronunciation" => 6,
            "priming" => 7,
            "mix" => 8,
            "postproduction" => 9,
            "timeline" => 10,
            "outputs" => 11,
            other => bail!("<episode> does not allow <{other}>"),
        };
        if position + 1 < last {
            bail!("<{name}> is in the wrong order");
        }
        if seen.contains(&position) && position != 6 {
            bail!("<{name}> appears more than once");
        }
        seen.push(position);
        last = position + 1;

        match name {
            "show" => show = Some(parse_show(child)?),
            "title" => title = Some(text(child)),
            "description" => {}
            "shownotes" => shownotes = Some(parse_shownotes(child)?),
            "voices" => voices = Some(parse_voices(child)?),
            "sounds" => pools = Some(parse_sounds(child)?),
            "pronunciation" => pronunciation.push(parse_pronunciation(child)?),
            "priming" => priming_block = Some(parse_priming(child)?),
            "mix" => mix = Some(parse_mix(child)?),
            "postproduction" => postproduction = Some(parse_postproduction(child)?),
            "timeline" => timeline = Some(parse_timeline(child)?),
            "outputs" => outputs = Some(parse_outputs(child)?),
            _ => unreachable!(),
        }
    }

    Ok(Episode {
        date,
        lang,
        seed,
        priming,
        show: show.context("episode/show is missing")?,
        title,
        shownotes,
        voices: voices.context("episode/voices is missing")?,
        pools: pools.unwrap_or_default(),
        pronunciation,
        priming_block,
        mix: mix.unwrap_or_else(Mix::with_defaults),
        postproduction: postproduction.unwrap_or_default(),
        timeline: timeline.context("episode/timeline is missing")?,
        outputs: outputs.context("episode/outputs is missing")?,
    })
}

fn parse_show(node: roxmltree::Node) -> Result<Show> {
    forbid_attrs(node, &["name", "kind"])?;
    let mut show = Show {
        name: required(node, "name")?,
        artwork: None,
        artwork_credit: None,
        artwork_copyright: None,
        artwork_source: None,
        artwork_prompt: None,
        artwork_provider: None,
        artwork_model: None,
        artwork_color: None,
        author: None,
        category: None,
        link: None,
    };
    for child in elements(node) {
        match child.tag_name().name() {
            "artwork" => {
                forbid_attrs(
                    child,
                    &[
                        "src",
                        "credit",
                        "copyright",
                        "source",
                        "prompt",
                        "provider",
                        "model",
                        "color",
                    ],
                )?;
                // Reserved words are trimmed; a file path is kept verbatim.
                let src = required(child, "src")?;
                show.artwork = Some(match Artwork::parse(&src) {
                    Some(_) => src.trim().to_string(),
                    None => src,
                });
                show.artwork_credit = optional(child, "credit");
                show.artwork_copyright = optional(child, "copyright");
                show.artwork_source = optional(child, "source");
                show.artwork_prompt = optional(child, "prompt");
                show.artwork_provider = optional(child, "provider");
                show.artwork_model = optional(child, "model");
                show.artwork_color = optional(child, "color");
            }
            "author" => show.author = Some(text(child)),
            "category" => show.category = Some(text(child)),
            "link" => show.link = Some(text(child)),
            other => bail!("<show> does not allow <{other}>"),
        }
    }
    Ok(show)
}

fn parse_shownotes(node: roxmltree::Node) -> Result<Shownotes> {
    forbid_attrs(node, &["type"])?;
    let kind = match node.attribute("type") {
        None | Some("text") => ShownotesKind::Text,
        Some("html") => ShownotesKind::Html,
        Some("markdown") => ShownotesKind::Markdown,
        Some(other) => bail!("unknown shownotes type: {other}"),
    };
    Ok(Shownotes {
        kind,
        text: text(node),
    })
}

fn parse_voices(node: roxmltree::Node) -> Result<Vec<Voice>> {
    forbid_attrs(node, &[])?;
    let mut voices = Vec::new();
    for voice in elements(node) {
        if voice.tag_name().name() != "voice" {
            bail!("<voices> does not allow <{}>", voice.tag_name().name());
        }
        forbid_attrs(
            voice,
            &[
                "id", "provider", "model", "name", "style", "speed", "pitch", "lang",
            ],
        )?;
        voices.push(Voice {
            id: required(voice, "id")?,
            provider: required(voice, "provider")?,
            model: required(voice, "model")?,
            name: required(voice, "name")?,
            style: optional(voice, "style"),
            speed: number(voice, "speed")?,
            pitch: number(voice, "pitch")?,
            lang: optional(voice, "lang"),
        });
    }
    if voices.is_empty() {
        bail!("<voices> is empty");
    }
    Ok(voices)
}

fn parse_sounds(node: roxmltree::Node) -> Result<Vec<Pool>> {
    forbid_attrs(node, &[])?;
    let mut pools = Vec::new();
    for pool in elements(node) {
        if pool.tag_name().name() != "pool" {
            bail!("<sounds> does not allow <{}>", pool.tag_name().name());
        }
        forbid_attrs(
            pool,
            &[
                "id",
                "order",
                "gain",
                "gap",
                "credit",
                "copyright",
                "source",
            ],
        )?;
        let order = match pool.attribute("order") {
            None | Some("cycle") => Order::Cycle,
            Some("random") => Order::Random,
            Some("first") => Order::First,
            Some(other) => bail!("unknown pool/@order: {other}"),
        };
        let mut items = Vec::new();
        for item in elements(pool) {
            if item.tag_name().name() != "audio" {
                bail!("<pool> does not allow <{}>", item.tag_name().name());
            }
            items.push(parse_audio(item)?);
        }
        if items.is_empty() {
            bail!("<pool> without <audio>");
        }
        pools.push(Pool {
            id: required(pool, "id")?,
            order,
            gain: number(pool, "gain")?.unwrap_or(0.0),
            gap: duration_attr(pool, "gap")?.unwrap_or(0.0),
            credit: optional(pool, "credit"),
            copyright: optional(pool, "copyright"),
            source: optional(pool, "source"),
            items,
        });
    }
    Ok(pools)
}

fn parse_pronunciation(node: roxmltree::Node) -> Result<PronLayer> {
    forbid_attrs(node, &["lang"])?;
    let mut rules = Vec::new();
    for child in elements(node) {
        match child.tag_name().name() {
            "sub" => {
                forbid_attrs(child, &["match", "say"])?;
                rules.push(PronRule::Sub {
                    wrong: required(child, "match")?,
                    say: required(child, "say")?,
                });
            }
            "rule" => {
                forbid_attrs(child, &["match", "replace", "flags"])?;
                rules.push(PronRule::Rule {
                    pattern: required(child, "match")?,
                    replace: required(child, "replace")?,
                    flags: optional(child, "flags").unwrap_or_default(),
                });
            }
            "say-as" => {
                forbid_attrs(child, &["match", "interpret-as"])?;
                let _ = required(child, "match")?;
                rules.push(PronRule::SayAs {
                    interpret: required(child, "interpret-as")?,
                });
            }
            "protect" => {
                forbid_attrs(child, &["term"])?;
                rules.push(PronRule::Protect {
                    term: required(child, "term")?,
                });
            }
            other => bail!("<pronunciation> does not allow <{other}>"),
        }
    }
    Ok(PronLayer {
        lang: optional(node, "lang"),
        rules,
    })
}

fn parse_priming(node: roxmltree::Node) -> Result<Priming> {
    forbid_attrs(node, &["mode"])?;
    let mode = mode_opt(node.attribute("mode"))?;
    let mut conflicts = Vec::new();
    for child in elements(node) {
        if child.tag_name().name() != "conflict" {
            bail!("<priming> does not allow <{}>", child.tag_name().name());
        }
        forbid_attrs(child, &["a", "b", "action"])?;
        conflicts.push(Conflict {
            a: required(child, "a")?,
            b: required(child, "b")?,
            action: mode_opt(child.attribute("action"))?,
        });
    }
    if conflicts.is_empty() {
        bail!("<priming> without <conflict>");
    }
    Ok(Priming { mode, conflicts })
}

fn parse_mix(node: roxmltree::Node) -> Result<Mix> {
    forbid_attrs(
        node,
        &["loudness", "true-peak", "sample-rate", "crossfade", "duck"],
    )?;
    let mut mix = Mix::with_defaults();
    if let Some(value) = number(node, "loudness")? {
        mix.loudness = value;
    }
    if let Some(value) = number(node, "true-peak")? {
        mix.true_peak = value;
    }
    if let Some(value) = number(node, "sample-rate")? {
        mix.sample_rate = value as u32;
    }
    if let Some(value) = duration_attr(node, "crossfade")? {
        mix.crossfade = value;
    }
    if let Some(value) = number(node, "duck")? {
        mix.duck = value;
    }
    Ok(mix)
}

fn parse_postproduction(node: roxmltree::Node) -> Result<Postproduction> {
    forbid_attrs(node, &[])?;
    let mut effects = Vec::new();
    for child in elements(node) {
        match child.tag_name().name() {
            "high-pass" => {
                forbid_attrs(child, &["frequency"])?;
                effects.push(Effect::HighPass {
                    frequency: number(child, "frequency")?
                        .context("high-pass without frequency")?,
                });
            }
            "low-pass" => {
                forbid_attrs(child, &["frequency"])?;
                effects.push(Effect::LowPass {
                    frequency: number(child, "frequency")?.context("low-pass without frequency")?,
                });
            }
            "equalizer" => {
                forbid_attrs(child, &["type", "frequency", "gain", "q"])?;
                let kind = match child.attribute("type") {
                    None | Some("peak") => EqKind::Peak,
                    Some("low-shelf") => EqKind::LowShelf,
                    Some("high-shelf") => EqKind::HighShelf,
                    Some(other) => bail!("unknown equalizer type: {other}"),
                };
                effects.push(Effect::Equalizer {
                    kind,
                    frequency: number(child, "frequency")?
                        .context("equalizer without frequency")?,
                    gain: number(child, "gain")?.context("equalizer without gain")?,
                    q: number(child, "q")?,
                });
            }
            "compressor" => {
                forbid_attrs(
                    child,
                    &["threshold", "ratio", "attack", "release", "makeup"],
                )?;
                effects.push(Effect::Compressor {
                    threshold: number(child, "threshold")?
                        .context("compressor without threshold")?,
                    ratio: number(child, "ratio")?.unwrap_or(2.0),
                    attack: duration_attr(child, "attack")?.unwrap_or(0.020),
                    release: duration_attr(child, "release")?.unwrap_or(0.250),
                    makeup: number(child, "makeup")?.unwrap_or(0.0),
                });
            }
            "limiter" => {
                forbid_attrs(child, &["ceiling", "attack", "release"])?;
                effects.push(Effect::Limiter {
                    ceiling: number(child, "ceiling")?.unwrap_or(-1.0),
                    attack: duration_attr(child, "attack")?.unwrap_or(0.005),
                    release: duration_attr(child, "release")?.unwrap_or(0.050),
                });
            }
            other => bail!("<postproduction> does not allow <{other}>"),
        }
    }
    Ok(Postproduction { effects })
}

fn parse_timeline(node: roxmltree::Node) -> Result<Node> {
    forbid_attrs(node, &[])?;
    let mut children = elements(node);
    let seq = children.next().context("<timeline> without <seq>")?;
    if children.next().is_some() {
        bail!("<timeline> has more than one child");
    }
    if seq.tag_name().name() != "seq" {
        bail!("<timeline> does not start with <seq>");
    }
    build_node(seq, "timeline", &Style::default())
}

fn video_size(out: roxmltree::Node) -> Result<Option<(u32, u32)>> {
    let Some(value) = out.attribute("video") else {
        return Ok(None);
    };
    let (width, height) = value
        .split_once('x')
        .with_context(|| format!("video needs WIDTHxHEIGHT: {value}"))?;
    let width: u32 = width
        .parse()
        .with_context(|| format!("video width is not a number: {value}"))?;
    let height: u32 = height
        .parse()
        .with_context(|| format!("video height is not a number: {value}"))?;
    if width == 0 || height == 0 {
        bail!("video dimensions must be positive: {value}");
    }
    Ok(Some((width, height)))
}

fn parse_outputs(node: roxmltree::Node) -> Result<Vec<Output>> {
    forbid_attrs(node, &[])?;
    let mut outputs = Vec::new();
    for out in elements(node) {
        if out.tag_name().name() != "output" {
            bail!("<outputs> does not allow <{}>", out.tag_name().name());
        }
        forbid_attrs(
            out,
            &[
                "file",
                "container",
                "codec",
                "bitrate",
                "channels",
                "sample-rate",
                "chapters",
                "artwork",
                "video",
                "image",
            ],
        )?;
        let container = match required(out, "container")?.as_str() {
            "mp4" => FileFormat::Mp4,
            "wav" => FileFormat::Wav,
            "flac" => FileFormat::Flac,
            "mp3" => FileFormat::Mp3,
            other => bail!("unknown container: {other}"),
        };
        let codec = match out.attribute("codec") {
            None => Codec::default_for(container),
            Some("aac") => Codec::Aac,
            Some("pcm") => Codec::Pcm,
            Some("flac") => Codec::Flac,
            Some("mp3") => Codec::Mp3,
            Some(other) => bail!("unknown codec: {other}"),
        };
        outputs.push(Output {
            file: required(out, "file")?,
            container,
            codec,
            bitrate: optional(out, "bitrate"),
            channels: number(out, "channels")?.unwrap_or(2.0) as u8,
            sample_rate: number(out, "sample-rate")?.map(|v| v as u32),
            chapters: boolean(out, "chapters", true)?,
            artwork: artwork_flag(out)?,
            video: video_size(out)?,
            image: optional(out, "image"),
        });
    }
    if outputs.is_empty() {
        bail!("<outputs> is empty");
    }
    Ok(outputs)
}

/// `artwork` on an output only controls embedding. A generated cover is the
/// show artwork; accepting `card`/`auto` here would silently embed a file that
/// does not exist.
fn artwork_flag(out: roxmltree::Node) -> Result<bool> {
    match out.attribute("artwork") {
        Some("card") | Some("auto") => bail!(
            "<output>/@artwork is only true or false; a generated cover belongs in <show><artwork src=\"{}\"/></show>",
            out.attribute("artwork").unwrap_or_default()
        ),
        _ => boolean(out, "artwork", true),
    }
}

fn mode_opt(value: Option<&str>) -> Result<Option<PrimingMode>> {
    match value {
        None => Ok(None),
        Some("error") => Ok(Some(PrimingMode::Error)),
        Some("split") => Ok(Some(PrimingMode::Split)),
        Some("off") => Ok(Some(PrimingMode::Off)),
        Some(other) => bail!("unknown priming mode: {other}"),
    }
}

fn build_node(node: roxmltree::Node, parent: &str, inherited: &Style) -> Result<Node> {
    match node.tag_name().name() {
        "seq" => Ok(Node::Seq(container(node, inherited)?)),
        "par" => Ok(Node::Par(container(node, inherited)?)),
        "speech" => Ok(Node::Speech(parse_speech(node, inherited)?)),
        "audio" => Ok(Node::Audio(parse_audio(node)?)),
        "bed" => {
            if parent != "par" {
                bail!("<bed> is outside a <par>");
            }
            Ok(Node::Bed(parse_bed(node)?))
        }
        "pause" => Ok(Node::Pause(parse_pause(node)?)),
        "separator" => Ok(Node::Separator(parse_separator(node)?)),
        "chapter" => Ok(Node::Chapter(parse_chapter(node)?)),
        "ad" => {
            if parent != "seq" {
                bail!("<ad> is outside a <seq>");
            }
            Ok(Node::Ad(parse_ad(node, inherited)?))
        }
        other => bail!("<{parent}> does not allow <{other}>"),
    }
}

fn timing(node: roxmltree::Node) -> Result<Timing> {
    Ok(Timing {
        id: optional(node, "id"),
        begin: node.attribute("begin").map(time_ref).transpose()?,
        end: node.attribute("end").map(time_ref).transpose()?,
    })
}

fn style(node: roxmltree::Node) -> Result<Style> {
    Ok(Style {
        style: optional(node, "style"),
        speed: number(node, "speed")?,
        pitch: number(node, "pitch")?,
        lang: optional(node, "lang"),
    })
}

fn container(node: roxmltree::Node, inherited: &Style) -> Result<Container> {
    let is_par = node.tag_name().name() == "par";
    let mut allowed = vec!["id", "begin", "end", "style", "speed", "pitch", "lang"];
    if is_par {
        allowed.push("endsync");
    }
    forbid_attrs(node, &allowed)?;
    let endsync = if is_par {
        match node.attribute("endsync") {
            None => None,
            Some("first") => Some(Ends::First),
            Some("last") => Some(Ends::Last),
            Some(id) => Some(Ends::Id(id.to_string())),
        }
    } else {
        None
    };
    let effective = inherited.inherit(&style(node)?);
    let children = elements(node)
        .map(|child| build_node(child, node.tag_name().name(), &effective))
        .collect::<Result<Vec<_>>>()?;
    Ok(Container {
        timing: timing(node)?,
        endsync,
        children,
    })
}

fn parse_speech(node: roxmltree::Node, inherited: &Style) -> Result<Speech> {
    forbid_attrs(
        node,
        &[
            "id", "begin", "end", "style", "speed", "pitch", "lang", "speaker", "src", "priming",
        ],
    )?;
    let src = optional(node, "src");
    if src.is_some() && !text(node).is_empty() {
        bail!("<speech> has both src and text");
    }
    Ok(Speech {
        timing: timing(node)?,
        style: inherited.inherit(&style(node)?),
        priming: mode_opt(node.attribute("priming"))?,
        speaker: required(node, "speaker")?,
        src,
        units: units(node)?,
        unit_durations: Vec::new(),
        unit_files: Vec::new(),
    })
}

struct Units {
    out: Vec<Unit>,
    current: String,
    gap: f64,
}

fn units(node: roxmltree::Node) -> Result<Vec<Unit>> {
    let mut acc = Units {
        out: Vec::new(),
        current: String::new(),
        gap: 0.0,
    };
    walk_units(node, &mut acc)?;
    acc.flush(0.0);
    if let Some(last) = acc.out.last_mut() {
        last.gap_after = 0.0;
    }
    Ok(acc.out)
}

impl Units {
    fn flush(&mut self, gap: f64) {
        let normalized = normalize(&self.current);
        self.current.clear();
        if normalized.is_empty() {
            return;
        }
        if let Some(last) = self.out.last_mut() {
            last.gap_after = self.gap;
        }
        self.out.push(Unit {
            text: normalized,
            gap_after: 0.0,
        });
        self.gap = gap;
    }
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn walk_units(node: roxmltree::Node, acc: &mut Units) -> Result<()> {
    for child in node.children() {
        if child.is_text() {
            if let Some(value) = child.text() {
                acc.current.push_str(value);
            }
            continue;
        }
        if !child.is_element() {
            continue;
        }
        match child.tag_name().name() {
            "break" => {
                forbid_attrs(child, &["time"])?;
                acc.flush(duration(&required(child, "time")?)?);
            }
            "isolate" => {
                forbid_attrs(child, &[])?;
                acc.flush(SPLICE_GAP);
            }
            "emphasis" => {
                forbid_attrs(child, &["level"])?;
                walk_units(child, acc)?;
            }
            "prosody" => {
                forbid_attrs(child, &["rate", "pitch", "volume"])?;
                walk_units(child, acc)?;
            }
            other => bail!("<speech> does not allow <{other}>"),
        }
    }
    Ok(())
}

fn parse_audio(node: roxmltree::Node) -> Result<Audio> {
    forbid_attrs(
        node,
        &[
            "id",
            "begin",
            "end",
            "src",
            "credit",
            "copyright",
            "source",
            "role",
            "gain",
            "trim",
            "fade-in",
            "fade-out",
        ],
    )?;
    let role = match node.attribute("role") {
        None => Role::Sfx,
        Some(value) => Role::parse(value).with_context(|| format!("unknown role: {value}"))?,
    };
    let trim = match node.attribute("trim") {
        None => None,
        Some(value) => {
            let (start, end) = value
                .split_once('-')
                .with_context(|| format!("trim without a range: {value}"))?;
            Some((duration(start)?, duration(end)?))
        }
    };
    Ok(Audio {
        timing: timing(node)?,
        src: required(node, "src")?,
        credit: optional(node, "credit"),
        copyright: optional(node, "copyright"),
        source: optional(node, "source"),
        role,
        gain: number(node, "gain")?.unwrap_or(0.0),
        trim,
        fade_in: duration_attr(node, "fade-in")?.unwrap_or(0.0),
        fade_out: duration_attr(node, "fade-out")?.unwrap_or(0.0),
    })
}

fn parse_bed(node: roxmltree::Node) -> Result<Bed> {
    forbid_attrs(
        node,
        &[
            "id",
            "begin",
            "end",
            "src",
            "credit",
            "copyright",
            "source",
            "gain",
            "duck",
            "loop",
            "fade-in",
            "fade-out",
        ],
    )?;
    Ok(Bed {
        timing: timing(node)?,
        src: required(node, "src")?,
        credit: optional(node, "credit"),
        copyright: optional(node, "copyright"),
        source: optional(node, "source"),
        gain: number(node, "gain")?.unwrap_or(0.0),
        duck: boolean(node, "duck", true)?,
        loop_: boolean(node, "loop", false)?,
        fade_in: duration_attr(node, "fade-in")?.unwrap_or(0.0),
        fade_out: duration_attr(node, "fade-out")?.unwrap_or(0.0),
    })
}

fn parse_pause(node: roxmltree::Node) -> Result<Pause> {
    forbid_attrs(node, &["id", "begin", "end", "time"])?;
    Ok(Pause {
        timing: timing(node)?,
        time: duration(&required(node, "time")?)?,
    })
}

fn parse_separator(node: roxmltree::Node) -> Result<Separator> {
    forbid_attrs(node, &["id", "begin", "end", "pool", "gain"])?;
    Ok(Separator {
        timing: timing(node)?,
        pool: required(node, "pool")?,
        gain: number(node, "gain")?,
    })
}

fn parse_chapter(node: roxmltree::Node) -> Result<Chapter> {
    forbid_attrs(
        node,
        &[
            "title",
            "img",
            "img-credit",
            "img-copyright",
            "img-source",
            "url",
            "hidden",
        ],
    )?;
    Ok(Chapter {
        title: required(node, "title")?,
        img: optional(node, "img"),
        img_credit: optional(node, "img-credit"),
        img_copyright: optional(node, "img-copyright"),
        img_source: optional(node, "img-source"),
        url: optional(node, "url"),
        hidden: boolean(node, "hidden", false)?,
    })
}

fn parse_ad(node: roxmltree::Node, inherited: &Style) -> Result<Ad> {
    forbid_attrs(node, &[])?;
    let mut children = Vec::new();
    for child in elements(node) {
        let name = child.tag_name().name();
        if name == "ad" || name == "chapter" {
            bail!("<ad> cannot contain <{name}>");
        }
        children.push(build_node(child, "ad", inherited)?);
    }
    Ok(Ad {
        timing: timing(node)?,
        children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<episode xmlns="urn:podml:1" version="1" date="2026-01-12" lang="en">
  <show name="Minimal"/>
  <voices>
    <voice id="host" provider="silent" model="m" name="n"/>
  </voices>
  <timeline>
    <seq>
      <speech speaker="host">Hello. World.</speech>
    </seq>
  </timeline>
  <outputs>
    <output file="out.wav" container="wav" codec="pcm" chapters="false" artwork="false"/>
  </outputs>
</episode>
"#;

    #[test]
    fn parses_a_minimal_document() {
        let episode = parse_episode(DOCUMENT).unwrap();
        assert_eq!(episode.date, "2026-01-12");
        assert_eq!(episode.voices.len(), 1);
        let Node::Seq(container) = &episode.timeline else {
            panic!("timeline is not a sequence");
        };
        let Node::Speech(speech) = &container.children[0] else {
            panic!("first child is not speech");
        };
        assert_eq!(speech.speaker, "host");
        assert_eq!(speech.units.len(), 1);
    }

    #[test]
    fn rejects_unknown_attribute() {
        let broken = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\" loud=\"true\"/>",
        );
        let error = parse_episode(&broken).unwrap_err().to_string();
        assert!(error.contains("loud"), "{error}");
    }

    #[test]
    fn rejects_ad_outside_sequence() {
        let broken = DOCUMENT.replace(
            "<seq>\n      <speech speaker=\"host\">Hello. World.</speech>\n    </seq>",
            "<seq>\n      <par><ad/></par>\n    </seq>",
        );
        let error = parse_episode(&broken).unwrap_err().to_string();
        assert!(error.contains("ad"), "{error}");
    }

    #[test]
    fn parses_a_video_output() {
        let with_video = DOCUMENT.replace(
            r#"<output file="out.wav" container="wav" codec="pcm" chapters="false" artwork="false"/>"#,
            r#"<output file="out.mp4" container="mp4" codec="aac" video="1080x1920" image="frame.png" chapters="false"/>"#,
        );
        let episode = parse_episode(&with_video).unwrap();
        assert_eq!(episode.outputs[0].video, Some((1080, 1920)));
        assert_eq!(episode.outputs[0].image.as_deref(), Some("frame.png"));
    }

    #[test]
    fn a_generated_cover_belongs_on_the_show_not_the_output() {
        let broken = DOCUMENT.replace(
            r#"<output file="out.wav" container="wav" codec="pcm" chapters="false" artwork="false"/>"#,
            r#"<output file="out.wav" container="wav" codec="pcm" artwork="card"/>"#,
        );
        let error = parse_episode(&broken).unwrap_err().to_string();
        assert!(
            error.contains("a generated cover belongs in <show><artwork src=\"card\"/>"),
            "{error}"
        );
    }

    #[test]
    fn rejects_a_video_size_without_height() {
        let broken = DOCUMENT.replace(
            r#"<output file="out.wav" container="wav" codec="pcm" chapters="false" artwork="false"/>"#,
            r#"<output file="out.mp4" container="mp4" codec="aac" video="1080"/>"#,
        );
        let error = parse_episode(&broken).unwrap_err().to_string();
        assert!(error.contains("WIDTHxHEIGHT"), "{error}");
    }

    #[test]
    fn parses_a_postproduction_chain() {
        let with_chain = DOCUMENT.replace(
            "<timeline>",
            "<postproduction>\
             <high-pass frequency=\"80\"/>\
             <equalizer type=\"low-shelf\" frequency=\"100\" gain=\"2\"/>\
             <compressor threshold=\"-18\" ratio=\"2.5\"/>\
             <limiter ceiling=\"-1\"/>\
             </postproduction>\
             <timeline>",
        );
        let episode = parse_episode(&with_chain).unwrap();
        assert_eq!(episode.postproduction.effects.len(), 4);
    }

    #[test]
    fn parses_shownotes_and_credits() {
        let with_meta = DOCUMENT
            .replace(
                "<voices>",
                "<shownotes type=\"markdown\">Notes here.</shownotes><voices>",
            )
            .replace(
                "<show name=\"Minimal\"/>",
                "<show name=\"Minimal\"><artwork src=\"artwork.png\" credit=\"Artist\" copyright=\"CC BY 4.0\" source=\"https://example.org/art\"/></show>",
            );
        let episode = parse_episode(&with_meta).unwrap();
        let notes = episode.shownotes.as_ref().expect("shownotes");
        assert_eq!(notes.text, "Notes here.");
        assert_eq!(notes.kind, crate::model::ShownotesKind::Markdown);
        assert_eq!(episode.show.artwork_credit.as_deref(), Some("Artist"));
        assert_eq!(
            episode.show.artwork_source.as_deref(),
            Some("https://example.org/art")
        );
    }

    #[test]
    fn parses_generated_artwork_variants() {
        let auto = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\"><artwork src=\"auto\" prompt=\"two microphones on a warm table\" provider=\"gemini\" model=\"gemini-nano-banana-3\" credit=\"Cover\"/></show>",
        );
        let episode = parse_episode(&auto).unwrap();
        assert_eq!(episode.show.artwork.as_deref(), Some("auto"));
        assert_eq!(
            episode.show.artwork_prompt.as_deref(),
            Some("two microphones on a warm table")
        );
        assert_eq!(episode.show.artwork_provider.as_deref(), Some("gemini"));
        assert_eq!(
            episode.show.artwork_model.as_deref(),
            Some("gemini-nano-banana-3")
        );
        assert_eq!(episode.show.artwork_credit.as_deref(), Some("Cover"));
        assert!(episode.show.artwork_color.is_none());

        let card = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\"><artwork src=\"card\" color=\"#1d2a35\" copyright=\"talkmaster\"/></show>",
        );
        let episode = parse_episode(&card).unwrap();
        assert_eq!(episode.show.artwork.as_deref(), Some("card"));
        assert_eq!(episode.show.artwork_color.as_deref(), Some("#1d2a35"));
        assert_eq!(
            episode.show.artwork_copyright.as_deref(),
            Some("talkmaster")
        );
        assert!(episode.show.artwork_prompt.is_none());
        assert!(episode.show.artwork_provider.is_none());

        let padded = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\"><artwork src=\" card \"/></show>",
        );
        assert_eq!(
            parse_episode(&padded).unwrap().show.artwork.as_deref(),
            Some("card")
        );
        let spaced = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\"><artwork src=\"auto\" prompt=\"x\"/></show>",
        );
        let raw = spaced.replace("src=\"auto\"", "src=\" auto \"");
        assert_eq!(
            parse_episode(&raw).unwrap().show.artwork.as_deref(),
            Some("auto")
        );
    }

    #[test]
    fn rejects_an_unknown_artwork_attribute() {
        let broken = DOCUMENT.replace(
            "<show name=\"Minimal\"/>",
            "<show name=\"Minimal\"><artwork src=\"card\" tint=\"red\"/></show>",
        );
        let error = parse_episode(&broken).unwrap_err().to_string();
        assert!(error.contains("tint"), "{error}");
    }

    #[test]
    fn keeps_accepted_podml_syntax_after_dead_field_cleanup() {
        let document = DOCUMENT
            .replace(
                r#"<show name="Minimal"/>"#,
                "<show name=\"Minimal\" kind=\"podcast\"/>\n  <description>Text</description>",
            )
            .replace(
                "<timeline>",
                "<pronunciation><say-as match=\"123\" interpret-as=\"digits\"/></pronunciation>\n  <timeline>",
            );
        let episode = parse_episode(&document).unwrap();
        let rules = &episode.pronunciation[0].rules;
        assert!(
            matches!(rules.as_slice(), [PronRule::SayAs { interpret }] if interpret == "digits"),
            "{rules:?}"
        );
    }

    #[test]
    fn collapses_whitespace_runs_in_speech_text() {
        let padded = DOCUMENT.replace(
            "<speech speaker=\"host\">Hello. World.</speech>",
            "<speech speaker=\"host\">  Hello.\t\n World.  </speech>",
        );
        let episode = parse_episode(&padded).unwrap();
        let Node::Seq(container) = &episode.timeline else {
            panic!()
        };
        let Node::Speech(speech) = &container.children[0] else {
            panic!()
        };
        assert_eq!(speech.units[0].text, "Hello. World.");
    }

    #[test]
    fn keeps_isolate_as_separate_units() {
        let with_isolate = DOCUMENT.replace(
            "<speech speaker=\"host\">Hello. World.</speech>",
            "<speech speaker=\"host\">Hello.<isolate/>World.</speech>",
        );
        let episode = parse_episode(&with_isolate).unwrap();
        let Node::Seq(container) = &episode.timeline else {
            panic!();
        };
        let Node::Speech(speech) = &container.children[0] else {
            panic!();
        };
        assert_eq!(speech.units.len(), 2);
    }
}
