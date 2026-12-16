use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::log;
use crate::model::{Codec, Episode, FileFormat, Output};
use crate::timeline::{ChapterMark, Resolved};

/// Frame rate of a video output. The picture never changes, so this only has to
/// be smooth enough for a feed player, not the 25 or 30 of real footage.
const VIDEO_FPS: usize = 10;

#[derive(Serialize)]
struct Cues {
    duration: f64,
    chapters: Vec<CueChapter>,
    ads: Vec<CueAd>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shownotes: Option<CueShownotes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork: Option<CueCredit>,
}

#[derive(Serialize)]
struct CueShownotes {
    r#type: String,
    text: String,
}

#[derive(Serialize)]
struct CueCredit {
    #[serde(skip_serializing_if = "Option::is_none")]
    credit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

impl CueCredit {
    fn from_parts(
        credit: &Option<String>,
        copyright: &Option<String>,
        source: &Option<String>,
    ) -> Option<Self> {
        if credit.is_none() && copyright.is_none() && source.is_none() {
            return None;
        }
        Some(CueCredit {
            credit: credit.clone(),
            copyright: copyright.clone(),
            source: source.clone(),
        })
    }
}

#[derive(Serialize)]
struct CueChapter {
    start: f64,
    end: f64,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    img: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    img_credit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    img_copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    img_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

#[derive(Serialize)]
struct CueAd {
    start: f64,
    end: f64,
    filled: bool,
}

pub fn encode_all(
    episode: &Episode,
    resolved: &Resolved,
    mix_path: &Path,
    base: &Path,
    root: &Path,
) -> Result<Vec<PathBuf>> {
    let chapters: Vec<ChapterMark> = resolved
        .chapters
        .iter()
        .filter(|chapter| !chapter.hidden)
        .cloned()
        .collect();

    let mut written = Vec::new();
    // One metadata file serves every mp4 output; writing it inside the loop
    // below would race now that the outputs are encoded in parallel.
    let meta = if episode
        .outputs
        .iter()
        .any(|output| output.container == FileFormat::Mp4 && output.chapters)
        && !chapters.is_empty()
    {
        let path = root.join(".talkmaster").join("chapters.txt");
        write_meta(
            &path,
            &chapters,
            resolved.duration,
            episode.title.as_deref(),
        )?;
        Some(path)
    } else {
        None
    };

    for output in &episode.outputs {
        let target = base.join(&output.file);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let meta = if output.container == FileFormat::Mp4 && output.chapters && meta.is_some() {
            meta.clone()
        } else {
            None
        };
        written.push((output, target, meta));
    }

    // Outputs share one mix and differ only in encoding, so they can run at the
    // same time instead of one after another.
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = written
            .iter()
            .map(|(output, target, meta)| {
                scope.spawn(|| {
                    log::detail(&format!("encode {}", target.display()));
                    encode_one(
                        episode,
                        output,
                        mix_path,
                        target,
                        meta.as_deref(),
                        root,
                        resolved.duration,
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("encoder thread panicked")))
            })
            .collect()
    });
    let mut written: Vec<PathBuf> = written.into_iter().map(|(_, path, _)| path).collect();
    for (index, result) in results.into_iter().enumerate() {
        result?;
        write_cues(&written[index], resolved, &chapters, episode)?;
    }
    written.retain(|path| path.exists());
    Ok(written)
}

fn encode_one(
    episode: &Episode,
    output: &Output,
    mix_path: &Path,
    target: &Path,
    meta: Option<&Path>,
    root: &Path,
    duration: f64,
) -> Result<()> {
    let (mut args, has_still, cover_index, meta_index) =
        input_args(episode, output, mix_path, meta, root);

    args.push("-map".to_string());
    args.push("0:a:0".to_string());
    if let (Some(size), true) = (output.video, has_still) {
        push_video_output(&mut args, size, duration);
    }
    if let Some(index) = cover_index {
        push_cover(&mut args, index);
    }
    push_audio_output(&mut args, output, meta_index);
    args.push(target.display().to_string());

    let result = std::process::Command::new("ffmpeg")
        .args(&args)
        .output()
        .context("ffmpeg cannot be executed")?;
    if !result.status.success() {
        bail!(
            "ffmpeg fails for {}: {}",
            target.display(),
            String::from_utf8_lossy(&result.stderr).trim()
        );
    }
    Ok(())
}

fn input_args(
    episode: &Episode,
    output: &Output,
    mix_path: &Path,
    meta: Option<&Path>,
    root: &Path,
) -> (Vec<String>, bool, Option<usize>, Option<usize>) {
    let mut args: Vec<String> = vec!["-hide_banner", "-loglevel", "error", "-y"]
        .into_iter()
        .map(str::to_string)
        .collect();
    args.push("-i".to_string());
    args.push(mix_path.display().to_string());

    // A video output shows one still image for the full programme. The image is
    // read as a single frame and repeated inside the filter graph: an input that
    // already yields every frame would run the framing (blur, scale, overlay) on
    // each of them, for a picture that never changes.
    let still = match output.video {
        Some(_) => output
            .image
            .as_ref()
            .or(episode.show.artwork.as_ref())
            .map(|image| root.join(image)),
        None => None,
    };
    if let Some(path) = &still {
        args.push("-framerate".to_string());
        args.push(VIDEO_FPS.to_string());
        args.push("-i".to_string());
        args.push(path.display().to_string());
    }

    let mut next_input = 1 + usize::from(still.is_some());
    let cover = if output.container == FileFormat::Mp4 && output.artwork && output.video.is_none() {
        episode
            .show
            .artwork
            .as_ref()
            .map(|artwork| root.join(artwork))
    } else {
        None
    };
    let cover_index = cover.as_ref().map(|path| {
        let index = next_input;
        next_input += 1;
        args.push("-i".to_string());
        args.push(path.display().to_string());
        index
    });
    let meta_index = meta.map(|path| {
        let index = next_input;
        args.push("-i".to_string());
        args.push(path.display().to_string());
        index
    });
    (args, still.is_some(), cover_index, meta_index)
}

fn push_video_output(args: &mut Vec<String>, size: (u32, u32), duration: f64) {
    let (width, height) = size;
    // S28 guarantees an image; the frame gets a blurred enlargement of it
    // behind the untouched aspect ratio of the image itself. Only one frame
    // ever passes the graph, the loop below repeats it for the programme.
    let filter = format!(
        "[1:v]split=2[bg][fg];\
         [bg]scale={width}:{height}:force_original_aspect_ratio=increase,\
         crop={width}:{height},boxblur=luma_radius=40:luma_power=2,\
         eq=brightness=-0.06[bgb];\
         [fg]scale={width}:{height}:force_original_aspect_ratio=decrease[fgs];\
         [bgb][fgs]overlay=(W-w)/2:(H-h)/2,format=yuv420p,\
         loop=loop=-1:size=1:start=0,fps={VIDEO_FPS}[v]"
    );
    args.push("-filter_complex".to_string());
    args.push(filter);
    args.push("-map".to_string());
    args.push("[v]".to_string());
    args.push("-c:v".to_string());
    args.push("libx264".to_string());
    args.push("-preset".to_string());
    // Nothing moves, so the cheapest preset with a still-image tune keeps
    // the run short; the slightly higher CRF pays for what ultrafast gives
    // up. Motion search buys nothing on a frozen frame.
    args.push("ultrafast".to_string());
    args.push("-tune".to_string());
    args.push("stillimage".to_string());
    args.push("-crf".to_string());
    args.push("18".to_string());
    args.push("-profile:v".to_string());
    args.push("high".to_string());
    args.push("-t".to_string());
    args.push(format!("{duration:.3}"));
    args.push("-shortest".to_string());
    args.push("-movflags".to_string());
    args.push("+faststart".to_string());
}

fn push_cover(args: &mut Vec<String>, index: usize) {
    args.push("-map".to_string());
    args.push(format!("{index}:v:0"));
    args.push("-c:v".to_string());
    args.push("copy".to_string());
    args.push("-disposition:v:0".to_string());
    args.push("attached_pic".to_string());
}

fn push_audio_output(args: &mut Vec<String>, output: &Output, meta_index: Option<usize>) {
    let codec = match output.codec {
        Codec::Aac => "aac",
        Codec::Pcm => "pcm_s16le",
        Codec::Flac => "flac",
        Codec::Mp3 => "libmp3lame",
    };
    args.push("-c:a".to_string());
    args.push(codec.to_string());
    if output.codec.lossy() {
        let bitrate = output.bitrate.clone().unwrap_or_else(|| "128k".to_string());
        args.push("-b:a".to_string());
        args.push(bitrate);
    }
    args.push("-ac".to_string());
    args.push(output.channels.to_string());
    if let Some(rate) = output.sample_rate {
        args.push("-ar".to_string());
        args.push(rate.to_string());
    }
    if let Some(index) = meta_index {
        args.push("-map_metadata".to_string());
        args.push(index.to_string());
    }
}

fn write_meta(
    path: &Path,
    chapters: &[ChapterMark],
    duration: f64,
    title: Option<&str>,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = String::from(";FFMETADATA1\n");
    if let Some(title) = title {
        out.push_str(&format!("title={}\n", clean(title)));
    }
    for (index, chapter) in chapters.iter().enumerate() {
        let end = chapters
            .get(index + 1)
            .map(|next| next.start)
            .unwrap_or(duration);
        out.push_str("[CHAPTER]\n");
        out.push_str("TIMEBASE=1/1000\n");
        out.push_str(&format!(
            "START={}\n",
            (chapter.start * 1000.0).round() as i64
        ));
        out.push_str(&format!("END={}\n", (end * 1000.0).round() as i64));
        out.push_str(&format!("title={}\n", clean(&chapter.title)));
    }
    std::fs::write(path, out)?;
    Ok(())
}

fn write_cues(
    target: &Path,
    resolved: &Resolved,
    chapters: &[ChapterMark],
    episode: &Episode,
) -> Result<()> {
    let shownotes = episode.shownotes.as_ref().map(|notes| CueShownotes {
        r#type: match notes.kind {
            crate::model::ShownotesKind::Text => "text",
            crate::model::ShownotesKind::Html => "html",
            crate::model::ShownotesKind::Markdown => "markdown",
        }
        .to_string(),
        text: notes.text.clone(),
    });
    let cues = Cues {
        duration: resolved.duration,
        chapters: chapters
            .iter()
            .enumerate()
            .map(|(index, chapter)| CueChapter {
                start: chapter.start,
                end: chapters
                    .get(index + 1)
                    .map(|next| next.start)
                    .unwrap_or(resolved.duration),
                title: chapter.title.clone(),
                img: chapter.img.clone(),
                img_credit: chapter.img_credit.clone(),
                img_copyright: chapter.img_copyright.clone(),
                img_source: chapter.img_source.clone(),
                url: chapter.url.clone(),
            })
            .collect(),
        ads: resolved
            .ads
            .iter()
            .map(|ad| CueAd {
                start: ad.start,
                end: ad.end,
                filled: ad.filled,
            })
            .collect(),
        shownotes,
        artwork: CueCredit::from_parts(
            &episode.show.artwork_credit,
            &episode.show.artwork_copyright,
            &episode.show.artwork_source,
        ),
    };
    let path = PathBuf::from(format!("{}.cues.json", target.display()));
    std::fs::write(path, serde_json::to_string_pretty(&cues)?)?;
    Ok(())
}

fn clean(value: &str) -> String {
    value.replace(['\n', '\r'], " ").replace('=', "-")
}
