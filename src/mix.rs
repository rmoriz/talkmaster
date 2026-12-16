use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};

use crate::log;
use crate::model::{Effect, EqKind, Mix, Postproduction, Role};
use crate::timeline::Resolved;

/// Length of one mixing window, in seconds.
///
/// Placement works by delaying a stream to its position and padding it out, so
/// a graph that holds every clip of a long programme sums hundreds of
/// programme-length streams at once — one core, minutes of work. The programme
/// is therefore cut into windows: only the clips that actually sound inside a
/// window enter its graph, and the windows are mixed in parallel.
const SEGMENT: f64 = 120.0;

pub fn mix(resolved: &Resolved, mix: &Mix, post: &Postproduction, target: &Path) -> Result<()> {
    if resolved.clips.is_empty() {
        bail!("no clips to mix");
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let total = resolved
        .clips
        .iter()
        .map(|clip| clip.start + clip.duration)
        .fold(0.0_f64, f64::max);
    let rate = mix.sample_rate;
    let windows = windows(total);
    let parts = target.with_extension("parts");
    std::fs::create_dir_all(&parts)?;
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2)
        .clamp(1, 16);

    let (voice, music, beds) = bus_sources(resolved, rate, &parts)?;

    if log::level() >= 3 {
        for clip in &resolved.clips {
            eprintln!(
                "    clip {:?} {} {:.3}+{:.3} bed={} duck={}",
                clip.role,
                clip.path.display(),
                clip.start,
                clip.duration,
                clip.bed,
                clip.duck
            );
        }
    }
    log::detail(&format!(
        "mix {} clips at {} Hz in {} window(s)",
        resolved.clips.len(),
        rate,
        windows.len()
    ));

    // The ducks need the voice of their window, so the voices come first.
    let nothing = |_: usize| None;
    let voices = render("voice", &voice, &windows, rate, nothing, workers, &parts)?;
    let music = render("music", &music, &windows, rate, nothing, workers, &parts)?;
    let ducking = beds.iter().any(|bed| bed.duck);
    let beds = render(
        "bed",
        &beds,
        &windows,
        rate,
        |index| voices.get(index).cloned().flatten().filter(|_| ducking),
        workers,
        &parts,
    )?;

    // Window by window: whatever buses exist are summed, silence fills the rest.
    let segments = combine_windows(&voices, &music, &beds, &windows, rate, workers, &parts)?;

    let list = parts.join("segments.txt");
    let mut lines = String::new();
    for segment in &segments {
        lines.push_str(&format!("file '{}'\n", segment.display()));
    }
    std::fs::write(&list, lines)?;

    // Post production sees the whole programme, not the windows, so no gain
    // step or compressor state is reset at a seam.
    let programme = parts.join("programme.wav");
    // The limiters belong behind the gain — in front of it they pin the peak to
    // the ceiling and leave the measurement no room to raise anything.
    let filters: Vec<String> = post
        .effects
        .iter()
        .filter(|effect| !matches!(effect, Effect::Limiter { .. }))
        .map(effect_filter)
        .collect();
    let mut command: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list.display().to_string(),
    ];
    if !filters.is_empty() {
        command.extend(["-af".to_string(), filters.join(",")]);
    }
    command.extend([
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        "-ac".to_string(),
        "2".to_string(),
        programme.display().to_string(),
    ]);
    if std::env::var("TALKMASTER_DEBUG").is_ok() || log::level() >= 3 {
        eprintln!("ffmpeg {}", command.join(" "));
    }
    run(&command)?;
    if std::env::var("TALKMASTER_KEEP_PARTS").is_ok() {
        log::detail(&format!("intermediate {}", programme.display()));
    }

    postprocess(&programme, target, mix, post, rate)?;
    if std::env::var("TALKMASTER_KEEP_PARTS").is_err() {
        let _ = std::fs::remove_dir_all(&parts);
    }
    Ok(())
}

fn bus_sources(
    resolved: &Resolved,
    rate: u32,
    parts: &Path,
) -> Result<(Vec<Source>, Vec<Source>, Vec<Source>)> {
    let mut voice = Vec::new();
    let mut music = Vec::new();
    let mut beds = Vec::new();
    for clip in &resolved.clips {
        let source = Source {
            path: if clip.loop_ {
                prepare_loop(&clip.path, rate, parts)?
            } else {
                clip.path.clone()
            },
            chain: chain(clip, rate),
            start: clip.start.max(0.0),
            duration: clip.duration,
            duck: clip.duck,
            loop_: clip.loop_,
        };
        if clip.bed {
            if clip.duration > 0.0 {
                beds.push(source);
            }
        } else if clip.role == Role::Voice {
            voice.push(source);
        } else {
            music.push(source);
        }
    }
    Ok((voice, music, beds))
}

fn combine_windows(
    voices: &[Option<PathBuf>],
    music: &[Option<PathBuf>],
    beds: &[Option<PathBuf>],
    windows: &[(f64, f64)],
    rate: u32,
    workers: usize,
    parts: &Path,
) -> Result<Vec<PathBuf>> {
    let segments: Vec<PathBuf> = windows
        .iter()
        .enumerate()
        .map(|(index, _)| parts.join(format!("segment-{index}.wav")))
        .collect();
    let results = schedule(windows.len(), workers, |index| {
        let window = windows[index];
        let present: Vec<PathBuf> = [voices, music, beds]
            .into_iter()
            .filter_map(|files| files.get(index).cloned().flatten())
            .collect();
        match present.len() {
            0 => silence(window, rate, &segments[index]),
            1 => {
                std::fs::rename(&present[0], &segments[index])?;
                Ok(())
            }
            count => amix(&present, count, rate, window.1 - window.0, &segments[index]),
        }
    });
    for result in results {
        result?;
    }
    Ok(segments)
}

fn postprocess(
    programme: &Path,
    target: &Path,
    mix: &Mix,
    post: &Postproduction,
    rate: u32,
) -> Result<()> {
    let limiters: Vec<Effect> = post
        .effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Limiter { .. }))
        .cloned()
        .collect();
    // `loudnorm` measures on the fly and moves its gain with the material, at
    // the price of a single-threaded pass that costs more than everything else
    // here together. One measurement and one constant gain is both cheaper and
    // calmer: a linear gain leaves the dynamics of the mix alone, and it cannot
    // step at a window seam.
    let gain = loudness_gain(programme, mix)?;
    log::detail(&format!("loudness {} dB", gain.round() as i64));
    let command: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        programme.display().to_string(),
        "-af".to_string(),
        {
            let mut chain = vec![format!("volume={gain}dB")];
            chain.extend(limiters.iter().map(effect_filter));
            chain.push(format!(
                "alimiter=limit={:.5}:attack=5:release=50:level=false:latency=true",
                // A decibel under the ceiling: the encoder's own overshoot then
                // stays below it as well.
                10f64.powf((mix.true_peak - 1.0) / 20.0)
            ));
            chain.join(",")
        },
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        "-ac".to_string(),
        "2".to_string(),
        target.display().to_string(),
    ];
    run(&command)
}

/// Gain in dB that brings the programme to the configured loudness. Peaks above
/// the ceiling are left to the limiters behind the gain: speech routinely peaks
/// around -1 dBFS while still sitting far below the loudness target, so capping
/// the gain at the remaining headroom would normalize almost nothing.
fn loudness_gain(programme: &Path, mix: &Mix) -> Result<f64> {
    let output = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-nostats",
            "-i",
            &programme.display().to_string(),
            "-af",
            "ebur128=peak=true",
            "-f",
            "null",
            "-",
        ])
        .output()
        .context("ffmpeg cannot be executed")?;
    if !output.status.success() {
        bail!(
            "loudness cannot be measured: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let Some(integrated) = measured(&text, "I:") else {
        return Ok(0.0);
    };
    if !integrated.is_finite() {
        return Ok(0.0);
    }
    Ok((mix.loudness - integrated).clamp(-24.0, 18.0))
}

/// The last value of an `ebur128` summary line, e.g. `  I:  -23.4 LUFS`.
fn measured(text: &str, key: &str) -> Option<f64> {
    text.lines()
        .rfind(|line| line.contains(key))?
        .split_whitespace()
        .find_map(|token| token.parse::<f64>().ok())
}

/// The windows that cover a programme of `total` seconds.
fn windows(total: f64) -> Vec<(f64, f64)> {
    let mut windows = Vec::new();
    let mut start = 0.0;
    while start < total {
        let end = (start + SEGMENT).min(total);
        windows.push((start, end));
        start = end;
    }
    windows
}

/// One clip on its way into the mix: where it starts, how long it lasts, and
/// the filter chain that shapes it.
struct Source {
    path: PathBuf,
    chain: String,
    start: f64,
    duration: f64,
    duck: bool,
    loop_: bool,
}

/// The per-clip chain without any placement: trimming, gain, tempo and fades
/// are properties of the clip itself.
fn chain(clip: &crate::timeline::Clip, rate: u32) -> String {
    let mut chain = String::new();
    if let Some((start, end)) = clip.trim {
        chain.push_str(&format!(
            "atrim=start={start}:end={end},asetpts=PTS-STARTPTS,"
        ));
    } else if clip.bed && clip.duration > 0.0 {
        chain.push_str(&format!(
            "apad,atrim=0:{},asetpts=PTS-STARTPTS,",
            clip.duration
        ));
    }
    if clip.gain_db != 0.0 {
        chain.push_str(&format!("volume={}dB,", clip.gain_db));
    }
    if (clip.speed - 1.0).abs() > f64::EPSILON {
        chain.push_str(&format!("atempo={},", clip.speed.clamp(0.5, 2.0)));
    }
    if clip.fade_in > 0.0 {
        chain.push_str(&format!("afade=t=in:st=0:d={},", clip.fade_in));
    }
    if clip.fade_out > 0.0 {
        let start = (clip.duration - clip.fade_out).max(0.0);
        chain.push_str(&format!("afade=t=out:st={start}:d={},", clip.fade_out));
    }
    chain.push_str(&format!(
        "aresample={rate},aformat=sample_fmts=fltp:channel_layouts=stereo"
    ));
    chain
}

/// What one clip contributes to one window: the part that overlaps it, moved to
/// its offset inside the window. `None` when the clip does not sound there.
fn place(source: &Source, window: (f64, f64)) -> Option<(String, bool)> {
    let (from, to) = window;
    let begin = source.start.max(from);
    let end = (source.start + source.duration).min(to);
    if end <= begin {
        return None;
    }
    let front = begin - source.start;
    let offset = ((begin - from) * 1000.0).round() as u64;
    Some((
        format!(
            "{},atrim=start={front}:end={},asetpts=PTS-STARTPTS,adelay={offset}|{offset}",
            source.chain,
            front + (end - begin)
        ),
        source.loop_,
    ))
}

/// Mix one bus over all windows in parallel; `duck` supplies the sidechain for
/// a window. Returns one entry per window, `None` where the bus is silent.
fn render<F>(
    name: &str,
    sources: &[Source],
    windows: &[(f64, f64)],
    rate: u32,
    duck: F,
    workers: usize,
    parts: &Path,
) -> Result<Vec<Option<PathBuf>>>
where
    F: Fn(usize) -> Option<PathBuf> + Sync,
{
    let files: Vec<PathBuf> = (0..windows.len())
        .map(|index| parts.join(format!("{name}-{index}.wav")))
        .collect();
    let results = schedule(windows.len(), workers, |index| {
        let window = windows[index];
        let placed: Vec<(PathBuf, String, bool)> = sources
            .iter()
            .filter_map(|source| {
                place(source, window).map(|(chain, loop_)| (source.path.clone(), chain, loop_))
            })
            .collect();
        if placed.is_empty() {
            return Ok(());
        }
        mix_window(&placed, window, rate, duck(index).as_deref(), &files[index])
    });
    let mut rendered = Vec::new();
    for (index, result) in results.into_iter().enumerate() {
        result?;
        rendered.push(files[index].exists().then(|| files[index].clone()));
    }
    Ok(rendered)
}

/// Duck the bed under the voice. The release is short on purpose: a bed that
/// outlives the last voice by a fraction of a second must be back at its own
/// gain before its fade-out starts, or the ending stays inaudible.
fn duck_filter(bus: &str, side: &str) -> String {
    format!("{bus}{side}sidechaincompress=threshold=0.05:ratio=6:attack=20:release=120[out]")
}

fn mix_window(
    placed: &[(PathBuf, String, bool)],
    window: (f64, f64),
    rate: u32,
    sidechain: Option<&Path>,
    target: &Path,
) -> Result<()> {
    let mut args = args();
    let mut filters = Vec::new();
    let mut labels = Vec::new();
    for (index, (path, chain, loop_)) in placed.iter().enumerate() {
        let input = input(&mut args, path, *loop_);
        let label = format!("[c{index}]");
        filters.push(format!("[{input}:a]{chain}{label}"));
        labels.push(label);
    }
    let mut bus = labels.concat();
    if labels.len() > 1 {
        filters.push(format!(
            "{bus}amix=inputs={}:duration=longest:normalize=0[bus]",
            labels.len()
        ));
        bus = "[bus]".to_string();
    }
    if let Some(sidechain) = sidechain {
        let input = input(&mut args, sidechain, false);
        let length = window.1 - window.0;
        filters.push(format!(
            "[{input}:a]apad=whole_dur={length},atrim=0:{length},asetpts=PTS-STARTPTS[side]"
        ));
        filters.push(duck_filter(&bus, "[side]"));
    } else {
        filters.push(format!("{bus}anull[busout]"));
    }
    // Every window has to come out exactly as long as it is, silence included,
    // or the programme would collapse by however much a window is empty.
    let length = window.1 - window.0;
    let tail = if sidechain.is_some() {
        "[out]"
    } else {
        "[busout]"
    };
    filters.push(format!(
        "{tail}apad=whole_dur={length},atrim=0:{length},asetpts=PTS-STARTPTS[out]"
    ));
    args.extend([
        "-filter_complex".to_string(),
        filters.join(";"),
        "-map".to_string(),
        "[out]".to_string(),
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        target.display().to_string(),
    ]);
    run(&args)
}

fn amix(files: &[PathBuf], count: usize, rate: u32, length: f64, target: &Path) -> Result<()> {
    let mut args = args();
    let mut labels = Vec::new();
    for file in files {
        let index = input(&mut args, file, false);
        labels.push(format!("[{index}:a]"));
    }
    args.extend([
        "-filter_complex".to_string(),
        format!(
            "{}amix=inputs={count}:duration=longest:normalize=0,apad=whole_dur={length},atrim=0:{length}[out]",
            labels.concat()
        ),
        "-map".to_string(),
        "[out]".to_string(),
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        target.display().to_string(),
    ]);
    run(&args)
}

fn silence(window: (f64, f64), rate: u32, target: &Path) -> Result<()> {
    let length = window.1 - window.0;
    let args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!("anullsrc=r={rate}:cl=stereo"),
        "-t".to_string(),
        format!("{length:.3}"),
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        target.display().to_string(),
    ];
    run(&args)
}

/// Run `task` for every index over `workers` threads and collect the outcomes
/// in order.
fn schedule<F>(count: usize, workers: usize, task: F) -> Vec<Result<()>>
where
    F: Fn(usize) -> Result<()> + Sync,
{
    let slots: Vec<Mutex<Option<Result<()>>>> = (0..count).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1).min(count.max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        break;
                    }
                    let outcome = task(index);
                    if let Ok(mut slot) = slots[index].lock() {
                        *slot = Some(outcome);
                    }
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|slot| slot.into_inner().unwrap_or(None).unwrap_or_else(|| Ok(())))
        .collect()
}

fn args() -> Vec<String> {
    vec!["-hide_banner", "-loglevel", "error", "-y"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn inputs(args: &[String]) -> usize {
    args.iter().filter(|argument| *argument == "-i").count()
}

/// `loop_` reads the input without an end: the clip's own `atrim` cuts it, and
/// a bed that repeats arrives here already crossfaded at its seam.
/// Turn a short asset into a seamless loop by crossfading it against itself.
///
/// The period ends where the crossfade begins, so the blend region contains
/// the tail fading out and the head fading in: the material at the seam is the
/// same on both sides, and the file can then be read with `-stream_loop -1`
/// without a click. Written once per bed into the parts directory.
fn prepare_loop(source: &Path, rate: u32, parts: &Path) -> Result<PathBuf> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let target = parts.join(format!(
        "loop-{}.wav",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let length = probe_duration(source)?;
    // Two crossfades need a quarter of the material; below that the file is
    // short enough that a butt joint is the lesser evil.
    let crossfade = 0.02_f64.min(length / 4.0);
    if crossfade < 0.01 {
        std::fs::copy(source, &target)?;
        return Ok(target);
    }
    let start = length - crossfade;
    let format = format!("aresample={rate},aformat=sample_fmts=fltp:channel_layouts=stereo");
    let filter = format!(
        "[0:a]{format},asplit=3[t0][t1][t2];\
         [t0]atrim=start={start}:end={length},asetpts=PTS-STARTPTS[out];\
         [t1]atrim=start=0:end={crossfade},asetpts=PTS-STARTPTS[head];\
         [t2]atrim=start={crossfade}:end={start},asetpts=PTS-STARTPTS[main];\
         [out][head]acrossfade=d={crossfade}:c1=tri:c2=tri[seam];\
         [seam][main]concat=n=2:v=0:a=1[prepared]"
    );
    let mut command = args();
    command.extend(["-i".to_string(), source.display().to_string()]);
    command.extend([
        "-filter_complex".to_string(),
        filter,
        "-map".to_string(),
        "[prepared]".to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        target.display().to_string(),
    ]);
    run(&command)?;
    Ok(target)
}

fn probe_duration(path: &Path) -> Result<f64> {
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
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .with_context(|| format!("ffprobe without a duration for {}", path.display()))
}

fn input(args: &mut Vec<String>, path: &Path, loop_: bool) -> usize {
    let index = inputs(args);
    if loop_ {
        args.extend(["-stream_loop".to_string(), "-1".to_string()]);
    }
    args.extend(["-i".to_string(), path.display().to_string()]);
    index
}

fn run(args: &[String]) -> Result<()> {
    if log::level() >= 3 {
        eprintln!("ffmpeg {}", args.join(" "));
    }
    let output = std::process::Command::new("ffmpeg")
        .args(args)
        .output()
        .context("ffmpeg cannot be executed")?;
    if !output.status.success() {
        bail!(
            "ffmpeg fails: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

pub fn effect_filter(effect: &Effect) -> String {
    match effect {
        Effect::HighPass { frequency } => format!("highpass=f={frequency}"),
        Effect::LowPass { frequency } => format!("lowpass=f={frequency}"),
        Effect::Equalizer {
            kind,
            frequency,
            gain,
            q,
        } => match kind {
            EqKind::Peak => format!(
                "equalizer=f={frequency}:t=q:w={}:g={gain}",
                q.unwrap_or(1.0)
            ),
            EqKind::LowShelf => format!("bass=g={gain}:f={frequency}"),
            EqKind::HighShelf => format!("treble=g={gain}:f={frequency}"),
        },
        Effect::Compressor {
            threshold,
            ratio,
            attack,
            release,
            makeup,
        } => format!(
            "acompressor=threshold={threshold}dB:ratio={ratio}:attack={}:release={}:makeup={:.4}",
            attack * 1000.0,
            release * 1000.0,
            10f64.powf(makeup / 20.0)
        ),
        Effect::Limiter {
            ceiling,
            attack,
            release,
        } => format!(
            "alimiter=limit={:.5}:attack={}:release={}:level=false:latency=true",
            10f64.powf(ceiling / 20.0),
            attack * 1000.0,
            release * 1000.0
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_effects_to_filters() {
        let high = effect_filter(&Effect::HighPass { frequency: 80.0 });
        assert_eq!(high, "highpass=f=80");
        let shelf = effect_filter(&Effect::Equalizer {
            kind: EqKind::LowShelf,
            frequency: 100.0,
            gain: 2.0,
            q: None,
        });
        assert_eq!(shelf, "bass=g=2:f=100");
        let compressor = effect_filter(&Effect::Compressor {
            threshold: -18.0,
            ratio: 2.5,
            attack: 0.02,
            release: 0.25,
            makeup: 2.0,
        });
        assert!(compressor.contains("threshold=-18dB"));
        assert!(compressor.contains("makeup=1.2589"));
        let limiter = effect_filter(&Effect::Limiter {
            ceiling: -1.0,
            attack: 0.005,
            release: 0.05,
        });
        assert!(limiter.contains("alimiter=limit=0.89125"));
    }

    fn source(start: f64, duration: f64) -> Source {
        Source {
            path: PathBuf::from("x.wav"),
            chain: "anull".to_string(),
            start,
            duration,
            duck: false,
            loop_: false,
        }
    }

    #[test]
    fn windows_cover_the_programme() {
        assert_eq!(windows(0.0), Vec::new());
        let windows = windows(SEGMENT * 2.5);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0], (0.0, SEGMENT));
        assert_eq!(windows[2], (SEGMENT * 2.0, SEGMENT * 2.5));
    }

    #[test]
    fn placement_keeps_only_the_overlap_with_the_window() {
        let placed = place(&source(110.0, 20.0), (120.0, 240.0)).unwrap().0;
        assert!(placed.contains("atrim=start=10:end=20"), "{placed}");
        assert!(placed.contains("adelay=0|0"), "{placed}");
        let placed = place(&source(200.0, 20.0), (120.0, 240.0)).unwrap().0;
        assert!(placed.contains("atrim=start=0:end=20"), "{placed}");
        assert!(placed.contains("adelay=80000|80000"), "{placed}");
        assert!(place(&source(10.0, 20.0), (120.0, 240.0)).is_none());
        assert!(place(&source(200.0, 20.0), (0.0, 120.0)).is_none());
    }

    #[test]
    fn placement_carries_the_loop_flag() {
        let mut looped = source(0.0, 20.0);
        looped.loop_ = true;
        assert!(place(&looped, (0.0, 120.0)).unwrap().1);
        assert!(!place(&source(0.0, 20.0), (0.0, 120.0)).unwrap().1);
    }

    #[test]
    fn the_duck_releases_before_a_short_tail_ends() {
        let filter = duck_filter("[bus]", "[side]");
        assert!(filter.contains("release=120"), "{filter}");
        assert!(!filter.contains("release=600"), "{filter}");
    }
}
