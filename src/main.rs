#![allow(dead_code)]

mod bom;
mod encode;
mod image;
mod log;
mod mix;
mod model;
mod parse;
mod speech;
mod timeline;
mod tts;
mod validate;
mod xml;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use model::{Node, Speech};

#[derive(Parser)]
#[command(name = "talkmaster", version, about = "Renderer for PODML documents")]
struct Cli {
    /// Increase detail on stderr; repeat for more (-v, -vv, -vvv).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and validate a document. No audio is produced.
    Check {
        doc: PathBuf,
        /// Provider definitions (default: <document dir>/talkmaster.toml).
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Print a bill of materials: every asset with its credits.
    Bom {
        doc: PathBuf,
        /// Emit JSON instead of a Markdown table.
        #[arg(long)]
        json: bool,
        /// Write to a file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Provider definitions (default: <document dir>/talkmaster.toml).
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Render a document into every output it declares.
    Render {
        doc: PathBuf,
        /// Re-synthesize and re-mix even when caches exist.
        #[arg(long)]
        force: bool,
        /// Override the voice provider for every voice: openai, gemini, elevenlabs, openrouter, openai-compatible, apple, silent, or a provider from talkmaster.toml.
        #[arg(long)]
        tts: Option<String>,
        /// Provider definitions (default: <document dir>/talkmaster.toml).
        #[arg(long)]
        config: Option<PathBuf>,
        /// Base directory for output files (default: the document directory).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Number of speech requests in flight (default: 4).
        #[arg(long)]
        jobs: Option<usize>,
        /// Keep every take, even when the voice comes back in another register.
        #[arg(long)]
        no_voice_guard: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    log::set(cli.verbose);
    match cli.command {
        Command::Check { doc, config } => check(&doc, config),
        Command::Bom {
            doc,
            json,
            out,
            config,
        } => bill_of_materials(&doc, json, out, config),
        Command::Render {
            doc,
            force,
            tts,
            config,
            out,
            jobs,
            no_voice_guard,
        } => render(&doc, force, tts, config, out, jobs, no_voice_guard),
    }
}

fn check(doc: &Path, config: Option<PathBuf>) -> Result<()> {
    let (text, root) = read_document(doc)?;
    log::step(&format!("parse {}", doc.display()));
    let episode = parse::parse_episode(&text)?;
    let providers = tts::config::Providers::load(&root, config.as_deref())?;
    log::step("validate");
    validate::validate(&episode, &root, &providers)?;
    let mut speeches = 0;
    count_speeches(&episode.timeline, &mut speeches);
    println!(
        "ok: {} · {} outputs · {} speech blocks",
        episode.date,
        episode.outputs.len(),
        speeches
    );
    Ok(())
}

fn bill_of_materials(
    doc: &Path,
    json: bool,
    out: Option<PathBuf>,
    config: Option<PathBuf>,
) -> Result<()> {
    let (text, root) = read_document(doc)?;
    log::step(&format!("parse {}", doc.display()));
    let episode = parse::parse_episode(&text)?;
    let providers = tts::config::Providers::load(&root, config.as_deref())?;
    log::step("validate");
    validate::validate(&episode, &root, &providers)?;
    let entries = bom::build(&episode, &providers);
    log::detail(&format!("{} assets", entries.len()));
    let body = if json {
        bom::json(&entries)?
    } else {
        bom::markdown(&entries)
    };
    match out {
        Some(path) => {
            std::fs::write(&path, &body)?;
            println!("{}", path.display());
        }
        None => println!("{body}"),
    }
    Ok(())
}

fn render(
    doc: &Path,
    force: bool,
    tts: Option<String>,
    config: Option<PathBuf>,
    out: Option<PathBuf>,
    jobs: Option<usize>,
    no_voice_guard: bool,
) -> Result<()> {
    let (text, root) = read_document(doc)?;
    log::step(&format!("parse {}", doc.display()));
    let mut episode = parse::parse_episode(&text)?;
    let providers = tts::config::Providers::load(&root, config.as_deref())?;
    log::step("validate");
    validate::validate(&episode, &root, &providers)?;

    let snapshot = episode.clone();
    let mut warnings: Vec<String> = Vec::new();
    log::step("prepare speech units");
    each_speech_mut(&mut episode.timeline, &mut |speech_block| {
        speech::prepare(&snapshot, speech_block, &root, &mut warnings)
    })?;

    let mut config = tts::Config::with_providers(providers);
    config.provider = tts;
    config.force = force;
    if let Some(jobs) = jobs {
        config.jobs = jobs;
    }
    config.voice_guard = !no_voice_guard;
    log::step("synthesize");
    tts::synthesize_all(&mut episode, &root, &config, &mut warnings)?;

    log::step("resolve timeline");
    let resolved = timeline::resolve(&episode, &root)?;
    let mix_path = root.join(".talkmaster").join("mix.wav");
    if force {
        let _ = std::fs::remove_file(&mix_path);
    }
    log::step("mix");
    log::detail(&format!(
        "postproduction {} effect(s)",
        episode.postproduction.effects.len()
    ));
    mix::mix(&resolved, &episode.mix, &episode.postproduction, &mix_path)?;

    // The cover comes after the mix because a card shows the programme length.
    log::step("artwork");
    image::generate(&mut episode, &root, &config, resolved.duration, force)?;

    let base = match out {
        None => root.clone(),
        Some(path) if path.is_absolute() => path,
        Some(path) => root.join(path),
    };
    log::step("encode");
    let written = encode::encode_all(&episode, &resolved, &mix_path, &base, &root)?;

    for warning in &warnings {
        eprintln!("warnung: {warning}");
    }
    for path in &written {
        println!("{}", path.display());
    }
    println!(
        "duration {:.1}s · {} chapters · {} ad positions",
        resolved.duration,
        resolved.chapters.iter().filter(|c| !c.hidden).count(),
        resolved.ads.len()
    );
    Ok(())
}

fn read_document(doc: &Path) -> Result<(String, PathBuf)> {
    let text = std::fs::read_to_string(doc)
        .with_context(|| format!("document is missing: {}", doc.display()))?;
    let canonical = doc
        .canonicalize()
        .with_context(|| format!("document is missing: {}", doc.display()))?;
    let root = canonical
        .parent()
        .map(Path::to_path_buf)
        .context("document has no parent directory")?;
    Ok((text, root))
}

fn each_speech_mut<F>(node: &mut Node, f: &mut F) -> Result<()>
where
    F: FnMut(&mut Speech) -> Result<()>,
{
    match node {
        Node::Seq(container) | Node::Par(container) => {
            for child in &mut container.children {
                each_speech_mut(child, f)?;
            }
        }
        Node::Ad(ad) => {
            for child in &mut ad.children {
                each_speech_mut(child, f)?;
            }
        }
        Node::Speech(speech_block) => f(speech_block)?,
        _ => {}
    }
    Ok(())
}

fn count_speeches(node: &Node, count: &mut usize) {
    match node {
        Node::Seq(container) | Node::Par(container) => {
            for child in &container.children {
                count_speeches(child, count);
            }
        }
        Node::Ad(ad) => {
            for child in &ad.children {
                count_speeches(child, count);
            }
        }
        Node::Speech(_) => *count += 1,
        _ => {}
    }
}
