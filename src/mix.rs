use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::log;
use crate::model::{Effect, EqKind, Mix, Postproduction, Role};
use crate::timeline::Resolved;

pub fn mix(
    resolved: &Resolved,
    mix: &Mix,
    post: &Postproduction,
    target: &Path,
) -> Result<()> {
    if resolved.clips.is_empty() {
        bail!("keine Clips zum Mischen");
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut args: Vec<String> = vec!["-hide_banner", "-loglevel", "error", "-y"]
        .into_iter()
        .map(str::to_string)
        .collect();
    for clip in &resolved.clips {
        args.push("-i".to_string());
        args.push(clip.path.display().to_string());
    }

    let total = resolved
        .clips
        .iter()
        .map(|clip| clip.start + clip.duration)
        .fold(0.0_f64, f64::max);
    let rate = mix.sample_rate;
    let mut filters: Vec<String> = Vec::new();
    let mut voice: Vec<String> = Vec::new();
    let mut music: Vec<String> = Vec::new();
    let mut beds: Vec<String> = Vec::new();

    for (index, clip) in resolved.clips.iter().enumerate() {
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
        let delay = (clip.start.max(0.0) * 1000.0).round() as u64;
        chain.push_str(&format!(
            "aresample={rate},aformat=sample_fmts=fltp:channel_layouts=stereo,adelay={delay}|{delay}[c{index}]"
        ));
        filters.push(format!("[{index}:a]{chain}"));
        let label = format!("[c{index}]");
        if clip.bed {
            if clip.duration > 0.0 {
                beds.push(label);
            }
        } else if clip.role == Role::Voice {
            voice.push(label);
        } else {
            music.push(label);
        }
    }

    let mut voice_bus = bus(&voice, "voicebus", &mut filters);
    let music_bus = bus(&music, "musicbus", &mut filters);
    let bed_bus = match (bus(&beds, "bedbus", &mut filters), voice_bus.clone()) {
        (Some(bed), Some(voice_label))
            if resolved.clips.iter().any(|clip| clip.bed && clip.duck) =>
        {
            // A filter output can only be consumed once, so split the voice bus
            // before using it as the sidechain of the compressor.
            filters.push(format!("{voice_label}asplit=2[voice_main][voice_side0]"));
            // The compressor ends with its sidechain. Pad the sidechain to the
            // whole programme so a ducked bed can outlive the last voice.
            filters.push(format!("[voice_side0]apad=whole_dur={total}[voice_side]"));
            filters.push(format!(
                "{bed}[voice_side]sidechaincompress=threshold=0.05:ratio=6:attack=20:release=600[bedduck]"
            ));
            voice_bus = Some("[voice_main]".to_string());
            Some("[bedduck]".to_string())
        }
        (bed, _) => bed,
    };

    let mut buses = Vec::new();
    for bus in [voice_bus, music_bus, bed_bus].into_iter().flatten() {
        buses.push(bus);
    }
    if buses.is_empty() {
        bail!("keine hörbaren Busse");
    }
    let mixed = if buses.len() == 1 {
        buses[0].clone()
    } else {
        filters.push(format!(
            "{}amix=inputs={}:duration=longest:normalize=0[mixed]",
            buses.concat(),
            buses.len()
        ));
        "[mixed]".to_string()
    };
    let mut stage = mixed;
    for (index, effect) in post.effects.iter().enumerate() {
        let label = format!("[post{index}]");
        filters.push(format!("{stage}{}{label}", effect_filter(effect)));
        stage = label;
    }
    filters.push(format!(
        "{stage}loudnorm=I={}:TP={}:LRA=11[out]",
        mix.loudness, mix.true_peak
    ));

    let command = args
        .into_iter()
        .chain([
            "-filter_complex".to_string(),
            filters.join(";"),
            "-map".to_string(),
            "[out]".to_string(),
            "-c:a".to_string(),
            "pcm_s16le".to_string(),
            "-ar".to_string(),
            rate.to_string(),
            "-ac".to_string(),
            "2".to_string(),
            target.display().to_string(),
        ])
        .collect::<Vec<_>>();

    log::detail(&format!(
        "mix {} clips at {} Hz",
        resolved.clips.len(),
        rate
    ));
    if std::env::var("TALKMASTER_DEBUG").is_ok() || log::level() >= 3 {
        eprintln!("ffmpeg {}", command.join(" "));
    }
    let output = std::process::Command::new("ffmpeg")
        .args(&command)
        .output()
        .context("ffmpeg nicht ausführbar")?;
    if !output.status.success() {
        bail!(
            "ffmpeg scheitert: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn bus(labels: &[String], name: &str, filters: &mut Vec<String>) -> Option<String> {
    match labels {
        [] => None,
        [single] => Some(single.clone()),
        many => {
            filters.push(format!(
                "{}amix=inputs={}:duration=longest:normalize=0[{}]",
                many.concat(),
                many.len(),
                name
            ));
            Some(format!("[{name}]"))
        }
    }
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
}
