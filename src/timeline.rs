use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::log;
use crate::model::*;

#[derive(Debug, Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub start: f64,
    pub duration: f64,
    pub gain_db: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    pub role: Role,
    pub bed: bool,
    pub duck: bool,
    pub loop_: bool,
    pub trim: Option<(f64, f64)>,
    pub speed: f64,
}

#[derive(Debug, Clone)]
pub struct ChapterMark {
    pub start: f64,
    pub title: String,
    pub img: Option<String>,
    pub img_credit: Option<String>,
    pub img_copyright: Option<String>,
    pub img_source: Option<String>,
    pub url: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub struct AdMark {
    pub start: f64,
    pub end: f64,
    pub filled: bool,
}

#[derive(Debug)]
pub struct Resolved {
    pub duration: f64,
    pub clips: Vec<Clip>,
    pub chapters: Vec<ChapterMark>,
    pub ads: Vec<AdMark>,
}

pub fn resolve(episode: &Episode, root: &Path) -> Result<Resolved> {
    let mut resolver = Resolver::new(episode, root);
    let (_, duration) = resolver.resolve(&[])?;
    log::detail(&format!(
        "timeline {:.1}s · {} clips · {} chapters · {} ads",
        duration,
        resolver.clips.len(),
        resolver.chapters.len(),
        resolver.ads.len()
    ));
    for clip in &resolver.clips {
        log::trace(&format!(
            "clip {:.2}s +{:.2}s {}",
            clip.start,
            clip.duration,
            clip.path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    Ok(Resolved {
        duration,
        clips: resolver.clips,
        chapters: resolver.chapters,
        ads: resolver.ads,
    })
}

struct Resolver<'a> {
    episode: &'a Episode,
    root: &'a Path,
    ids: HashMap<String, Vec<usize>>,
    memo: HashMap<Vec<usize>, (f64, f64)>,
    visiting: HashSet<Vec<usize>>,
    probes: HashMap<PathBuf, f64>,
    pool_uses: HashMap<String, usize>,
    clips: Vec<Clip>,
    chapters: Vec<ChapterMark>,
    ads: Vec<AdMark>,
}

impl<'a> Resolver<'a> {
    fn new(episode: &'a Episode, root: &'a Path) -> Self {
        let mut ids = HashMap::new();
        index_ids(&episode.timeline, &mut Vec::new(), &mut ids);
        Self {
            episode,
            root,
            ids,
            memo: HashMap::new(),
            visiting: HashSet::new(),
            probes: HashMap::new(),
            pool_uses: HashMap::new(),
            clips: Vec::new(),
            chapters: Vec::new(),
            ads: Vec::new(),
        }
    }

    fn resolve(&mut self, path: &[usize]) -> Result<(f64, f64)> {
        if let Some(value) = self.memo.get(path) {
            return Ok(*value);
        }
        if !self.visiting.insert(path.to_vec()) {
            bail!("Zeitangaben bilden einen Zyklus bei {path:?}");
        }
        let result = self.compute(path);
        self.visiting.remove(path);
        let value = result?;
        self.memo.insert(path.to_vec(), value);
        Ok(value)
    }

    fn compute(&mut self, path: &[usize]) -> Result<(f64, f64)> {
        let node = node_at(&self.episode.timeline, path).clone();
        let start = self.start_of(path)?;
        let end = match &node {
            Node::Seq(container) => {
                self.sequence(path, start, &container.children, &container.timing)?
            }
            Node::Ad(ad) => {
                if ad.children.is_empty() {
                    start
                } else {
                    self.sequence(path, start, &ad.children, &ad.timing)?
                }
            }
            Node::Par(container) => self.parallel(path, start, &container)?,
            Node::Bed(_) => {
                let parent = &path[..path.len().saturating_sub(1)];
                let (_, parent_end) = self.resolve(parent)?;
                parent_end
            }
            _ => self.leaf(path, start, &node)?,
        };
        if let Node::Ad(ad) = &node {
            self.ads.push(AdMark {
                start,
                end,
                filled: !ad.children.is_empty(),
            });
        }
        Ok((start, end))
    }

    fn sequence(
        &mut self,
        path: &[usize],
        start: f64,
        children: &[Node],
        timing: &Timing,
    ) -> Result<f64> {
        let mut end = start;
        for index in 0..children.len() {
            let child = child_path(path, index);
            let (_, child_end) = self.resolve(&child)?;
            end = end.max(child_end);
        }
        if timing.end.is_some() {
            end = self.explicit_end(path, start)?;
        }
        self.chapter_marks(path, start, end, children, false)?;
        Ok(end)
    }

    fn parallel(&mut self, path: &[usize], start: f64, container: &Container) -> Result<f64> {
        let children = &container.children;
        let mut ends: Vec<f64> = Vec::new();
        let mut beds: Vec<(usize, Option<f64>)> = Vec::new();

        for (index, child) in children.iter().enumerate() {
            let child_path = child_path(path, index);
            if matches!(child, Node::Bed(_)) {
                let explicit = if child.timing().end.is_some() {
                    let start = self.start_of(&child_path)?;
                    Some(self.explicit_end(&child_path, start)?)
                } else {
                    None
                };
                beds.push((index, explicit));
                continue;
            }
            let (_, child_end) = self.resolve(&child_path)?;
            ends.push(child_end);
        }

        let mut end = match &container.endsync {
            _ if ends.is_empty() => start,
            Some(Ends::First) => ends.iter().copied().fold(f64::INFINITY, f64::min),
            Some(Ends::Last) | None => ends.iter().copied().fold(start, f64::max),
            Some(Ends::Id(id)) => {
                let index = children
                    .iter()
                    .position(|child| child.id() == Some(id.as_str()))
                    .with_context(|| format!("endsync nennt kein Kind: {id}"))?;
                if matches!(children[index], Node::Bed(_)) {
                    bail!("endsync darf kein <bed> sein: {id}");
                }
                let child = child_path(path, index);
                self.resolve(&child)?.1
            }
        };
        if container.timing.end.is_some() {
            end = self.explicit_end(path, start)?;
        }
        // A bed with an explicit end may outlive the voices and keeps the
        // group open for its tail.
        for (_, explicit) in &beds {
            if let Some(bed_end) = explicit {
                end = end.max(*bed_end);
            }
        }
        for (index, explicit) in beds {
            let child = child_path(path, index);
            let child_start = self.start_of(&child)?;
            let bed_end = explicit.unwrap_or(end);
            if bed_end < child_start {
                bail!("<bed> endet vor seinem Start: {child:?}");
            }
            self.place_bed(&child, child_start, bed_end)?;
        }
        self.chapter_marks(path, start, end, children, true)?;
        Ok(end)
    }

    fn leaf(&mut self, path: &[usize], start: f64, node: &Node) -> Result<f64> {
        match node {
            Node::Speech(speech) => {
                if speech.units.len() != speech.unit_files.len()
                    || speech.units.len() != speech.unit_durations.len()
                {
                    bail!("speech ist noch nicht synthetisiert");
                }
                let mut cursor = start;
                for ((unit, file), duration) in speech
                    .units
                    .iter()
                    .zip(&speech.unit_files)
                    .zip(&speech.unit_durations)
                {
                    self.clips.push(Clip {
                        path: file.clone(),
                        start: cursor,
                        duration: *duration,
                        gain_db: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                        role: Role::Voice,
                        bed: false,
                        duck: false,
                        loop_: false,
                        trim: None,
                        speed: speech
                            .style
                            .speed
                            .or_else(|| {
                                self.episode
                                    .voice(&speech.speaker)
                                    .and_then(|voice| voice.speed)
                            })
                            .unwrap_or(1.0),
                    });
                    cursor += duration + unit.gap_after;
                }
                let _ = path;
                Ok(cursor)
            }
            Node::Audio(audio) => {
                let length = self.audio_length(audio)?;
                self.clips.push(Clip {
                    path: self.root.join(&audio.src),
                    start,
                    duration: length,
                    gain_db: audio.gain,
                    fade_in: audio.fade_in,
                    fade_out: audio.fade_out,
                    role: audio.role,
                    bed: false,
                    duck: false,
                    loop_: false,
                    trim: audio.trim,
                    speed: 1.0,
                });
                Ok(start + length)
            }
            Node::Pause(pause) => Ok(start + pause.time),
            Node::Separator(separator) => {
                let pool = self
                    .episode
                    .pool(&separator.pool)
                    .with_context(|| format!("unbekannter Pool: {}", separator.pool))?
                    .clone();
                let (item, length) = self.pick(&pool)?;
                self.clips.push(Clip {
                    path: self.root.join(&item.src),
                    start,
                    duration: length,
                    gain_db: separator.gain.unwrap_or(pool.gain),
                    fade_in: item.fade_in,
                    fade_out: item.fade_out,
                    role: item.role,
                    bed: false,
                    duck: false,
                    loop_: false,
                    trim: item.trim,
                    speed: 1.0,
                });
                Ok(start + length + pool.gap)
            }
            Node::Chapter(_) => Ok(start),
            _ => bail!("kein Blatt: {}", node.kind()),
        }
    }

    fn place_bed(&mut self, path: &[usize], start: f64, end: f64) -> Result<()> {
        let node = node_at(&self.episode.timeline, path).clone();
        let Node::Bed(bed) = node else {
            bail!("place_bed auf {}", node.kind());
        };
        let length = (end - start).max(0.0);
        self.clips.push(Clip {
            path: self.root.join(&bed.src),
            start,
            duration: length,
            gain_db: bed.gain,
            fade_in: bed.fade_in,
            fade_out: bed.fade_out,
            role: Role::Music,
            bed: true,
            duck: bed.duck,
            loop_: bed.loop_,
            trim: None,
            speed: 1.0,
        });
        self.memo.insert(path.to_vec(), (start, end));
        Ok(())
    }

    fn start_of(&mut self, path: &[usize]) -> Result<f64> {
        if path.is_empty() {
            return Ok(0.0);
        }
        let node = node_at(&self.episode.timeline, path).clone();
        let parent = &path[..path.len() - 1];
        let index = *path.last().unwrap();
        let parent_start = self.start_of(parent)?;
        match &node.timing().begin {
            Some(TimeRef::Offset(offset)) => Ok(parent_start + offset),
            Some(TimeRef::Anchor { id, edge, offset }) => {
                let target = self
                    .ids
                    .get(id)
                    .with_context(|| format!("Zeitangabe verweist auf unbekannte id: {id}"))?
                    .clone();
                let (begin, end) = self.resolve(&target)?;
                Ok(match edge {
                    Edge::Begin => begin + offset,
                    Edge::End => end + offset,
                })
            }
            None => {
                let parent_node = node_at(&self.episode.timeline, parent);
                if matches!(parent_node, Node::Seq(_) | Node::Ad(_)) {
                    if index == 0 {
                        Ok(parent_start)
                    } else {
                        let previous = child_path(parent, index - 1);
                        Ok(self.resolve(&previous)?.1)
                    }
                } else {
                    Ok(parent_start)
                }
            }
        }
    }

    fn explicit_end(&mut self, path: &[usize], _start: f64) -> Result<f64> {
        let node = node_at(&self.episode.timeline, path).clone();
        let parent = &path[..path.len().saturating_sub(1)];
        let parent_start = self.start_of(parent)?;
        match &node.timing().end {
            None => bail!("kein end gesetzt"),
            Some(TimeRef::Offset(offset)) => Ok(parent_start + offset),
            Some(TimeRef::Anchor { id, edge, offset }) => {
                let target = self
                    .ids
                    .get(id)
                    .with_context(|| format!("Zeitangabe verweist auf unbekannte id: {id}"))?
                    .clone();
                let (begin, end) = self.resolve(&target)?;
                Ok(match edge {
                    Edge::Begin => begin + offset,
                    Edge::End => end + offset,
                })
            }
        }
    }

    fn chapter_marks(
        &mut self,
        path: &[usize],
        start: f64,
        end: f64,
        children: &[Node],
        parallel: bool,
    ) -> Result<()> {
        for (index, child) in children.iter().enumerate() {
            let Node::Chapter(chapter) = child else {
                continue;
            };
            let at = if parallel {
                start
            } else {
                let next = children
                    .iter()
                    .enumerate()
                    .skip(index + 1)
                    .find(|(_, node)| !matches!(node, Node::Chapter(_)))
                    .map(|(next_index, _)| next_index);
                match next {
                    Some(next_index) => self.start_of(&child_path(path, next_index))?,
                    None => end,
                }
            };
            self.chapters.push(ChapterMark {
                start: at,
                title: chapter.title.clone(),
                img: chapter.img.clone(),
                img_credit: chapter.img_credit.clone(),
                img_copyright: chapter.img_copyright.clone(),
                img_source: chapter.img_source.clone(),
                url: chapter.url.clone(),
                hidden: chapter.hidden,
            });
        }
        Ok(())
    }

    fn audio_length(&mut self, audio: &Audio) -> Result<f64> {
        let path = self.root.join(&audio.src);
        let total = self.probe(&path)?;
        let length = match audio.trim {
            None => total,
            Some((from, to)) => (to - from).min(total - from).max(0.0),
        };
        Ok(length)
    }

    fn probe(&mut self, path: &Path) -> Result<f64> {
        if let Some(value) = self.probes.get(path) {
            return Ok(*value);
        }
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
            .context("ffprobe nicht ausführbar")?;
        if !output.status.success() {
            bail!(
                "ffprobe scheitert für {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let value: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .with_context(|| format!("ffprobe ohne Dauer für {}", path.display()))?;
        self.probes.insert(path.to_path_buf(), value);
        Ok(value)
    }

    fn pick(&mut self, pool: &Pool) -> Result<(Audio, f64)> {
        let occurrence = {
            let used = self.pool_uses.entry(pool.id.clone()).or_insert(0);
            let value = *used;
            *used += 1;
            value
        };
        let index = match pool.order {
            Order::First => 0,
            Order::Random => {
                (hash(&self.episode.seed, &pool.id, occurrence as u64) % pool.items.len() as u64)
                    as usize
            }
            Order::Cycle => {
                let mut order: Vec<usize> = (0..pool.items.len()).collect();
                order.sort_by_key(|i| hash(&self.episode.seed, &pool.id, *i as u64));
                order[occurrence % order.len()]
            }
        };
        let item = pool.items[index].clone();
        let length = self.audio_length(&item)?;
        Ok((item, length))
    }
}

fn hash(seed: &i64, pool: &str, index: u64) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(seed.to_be_bytes());
    hasher.update(pool.as_bytes());
    hasher.update(index.to_be_bytes());
    let digest = hasher.finalize();
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

fn child_path(parent: &[usize], index: usize) -> Vec<usize> {
    let mut path = parent.to_vec();
    path.push(index);
    path
}

fn node_at<'a>(node: &'a Node, path: &[usize]) -> &'a Node {
    let mut current = node;
    for index in path {
        current = match current {
            Node::Seq(container) => &container.children[*index],
            Node::Par(container) => &container.children[*index],
            Node::Ad(ad) => &ad.children[*index],
            _ => panic!("Pfad führt durch ein Blatt"),
        };
    }
    current
}

fn index_ids(node: &Node, path: &mut Vec<usize>, ids: &mut HashMap<String, Vec<usize>>) {
    if let Some(id) = node.id() {
        ids.insert(id.to_string(), path.clone());
    }
    let children: &[Node] = match node {
        Node::Seq(container) | Node::Par(container) => &container.children,
        Node::Ad(ad) => &ad.children,
        _ => return,
    };
    for (index, child) in children.iter().enumerate() {
        path.push(index);
        index_ids(child, path, ids);
        path.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splice_gap_is_short() {
        assert!(crate::parse::SPLICE_GAP > 0.0 && crate::parse::SPLICE_GAP < 0.5);
    }
}
