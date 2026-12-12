use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Episode {
    pub date: String,
    pub lang: String,
    pub seed: i64,
    pub priming: PrimingMode,
    pub show: Show,
    pub title: Option<String>,
    pub description: Option<String>,
    pub shownotes: Option<Shownotes>,
    pub voices: Vec<Voice>,
    pub pools: Vec<Pool>,
    pub pronunciation: Vec<PronLayer>,
    pub priming_block: Option<Priming>,
    pub mix: Mix,
    pub postproduction: Postproduction,
    pub timeline: Node,
    pub outputs: Vec<Output>,
}

impl Episode {
    pub fn voice(&self, id: &str) -> Option<&Voice> {
        self.voices.iter().find(|v| v.id == id)
    }

    pub fn pool(&self, id: &str) -> Option<&Pool> {
        self.pools.iter().find(|p| p.id == id)
    }
}

#[derive(Debug, Clone)]
pub struct Show {
    pub name: String,
    pub kind: Option<String>,
    /// `src` of `<artwork>`: a file path, `card`, or `auto`.
    pub artwork: Option<String>,
    pub artwork_credit: Option<String>,
    pub artwork_copyright: Option<String>,
    pub artwork_source: Option<String>,
    /// AI prompt for `src="auto"`; unused for a file or a card.
    pub artwork_prompt: Option<String>,
    /// Provider override for `src="auto"`; default `openai`.
    pub artwork_provider: Option<String>,
    /// Model override for `src="auto"`; the default depends on the provider.
    pub artwork_model: Option<String>,
    /// Card background as `#rrggbb`; default `#111111`.
    pub artwork_color: Option<String>,
    pub author: Option<String>,
    pub category: Option<String>,
    pub link: Option<String>,
}

impl Show {
    /// Whether `src` asks talkmaster to produce the cover instead of naming a file.
    pub fn artwork_generated(&self) -> Option<Artwork> {
        match self.artwork.as_deref() {
            Some("card") => Some(Artwork::Card),
            Some("auto") => Some(Artwork::Auto),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artwork {
    Card,
    Auto,
}

impl Artwork {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "card" => Some(Artwork::Card),
            "auto" => Some(Artwork::Auto),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Artwork::Card => "card",
            Artwork::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Voice {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub name: String,
    pub style: Option<String>,
    pub speed: Option<f64>,
    pub pitch: Option<f64>,
    pub lang: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Voice,
    Music,
    Sfx,
}

impl Role {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "voice" => Some(Role::Voice),
            "music" => Some(Role::Music),
            "sfx" => Some(Role::Sfx),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Cycle,
    Random,
    First,
}

#[derive(Debug, Clone)]
pub struct Shownotes {
    pub kind: ShownotesKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownotesKind {
    Text,
    Html,
    Markdown,
}

#[derive(Debug, Clone)]
pub struct Pool {
    pub id: String,
    pub order: Order,
    pub gain: f64,
    pub gap: f64,
    pub credit: Option<String>,
    pub copyright: Option<String>,
    pub source: Option<String>,
    pub items: Vec<Audio>,
}

#[derive(Debug, Clone, Default)]
pub struct Style {
    pub style: Option<String>,
    pub speed: Option<f64>,
    pub pitch: Option<f64>,
    pub lang: Option<String>,
}

impl Style {
    pub fn inherit(&self, child: &Style) -> Style {
        Style {
            style: child.style.clone().or_else(|| self.style.clone()),
            speed: child.speed.or(self.speed),
            pitch: child.pitch.or(self.pitch),
            lang: child.lang.clone().or_else(|| self.lang.clone()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timing {
    pub id: Option<String>,
    pub begin: Option<TimeRef>,
    pub end: Option<TimeRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimeRef {
    Offset(f64),
    Anchor { id: String, edge: Edge, offset: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Begin,
    End,
}

#[derive(Debug, Clone)]
pub struct Container {
    pub timing: Timing,
    pub style: Style,
    pub endsync: Option<Ends>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum Ends {
    First,
    Last,
    Id(String),
}

#[derive(Debug, Clone)]
pub struct Speech {
    pub timing: Timing,
    pub style: Style,
    pub priming: Option<PrimingMode>,
    pub speaker: String,
    pub src: Option<String>,
    pub units: Vec<Unit>,
    /// Filled after synthesis: duration of each unit in seconds.
    pub unit_durations: Vec<f64>,
    /// Filled after synthesis: cached WAV file per unit.
    pub unit_files: Vec<std::path::PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Unit {
    pub text: String,
    pub gap_after: f64,
}

#[derive(Debug, Clone)]
pub struct Audio {
    pub timing: Timing,
    pub src: String,
    pub credit: Option<String>,
    pub copyright: Option<String>,
    pub source: Option<String>,
    pub role: Role,
    pub gain: f64,
    pub trim: Option<(f64, f64)>,
    pub fade_in: f64,
    pub fade_out: f64,
}

#[derive(Debug, Clone)]
pub struct Bed {
    pub timing: Timing,
    pub src: String,
    pub credit: Option<String>,
    pub copyright: Option<String>,
    pub source: Option<String>,
    pub gain: f64,
    pub duck: bool,
    pub loop_: bool,
    pub fade_in: f64,
    pub fade_out: f64,
}

#[derive(Debug, Clone)]
pub struct Pause {
    pub timing: Timing,
    pub time: f64,
}

#[derive(Debug, Clone)]
pub struct Separator {
    pub timing: Timing,
    pub pool: String,
    pub gain: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Chapter {
    pub title: String,
    pub img: Option<String>,
    pub img_credit: Option<String>,
    pub img_copyright: Option<String>,
    pub img_source: Option<String>,
    pub url: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub struct Ad {
    pub timing: Timing,
    pub children: Vec<Node>,
}

impl Ad {
    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum Node {
    Seq(Container),
    Par(Container),
    Speech(Speech),
    Audio(Audio),
    Bed(Bed),
    Pause(Pause),
    Separator(Separator),
    Chapter(Chapter),
    Ad(Ad),
}

impl Node {
    pub fn timing(&self) -> &Timing {
        match self {
            Node::Seq(c) | Node::Par(c) => &c.timing,
            Node::Speech(s) => &s.timing,
            Node::Audio(a) => &a.timing,
            Node::Bed(b) => &b.timing,
            Node::Pause(p) => &p.timing,
            Node::Separator(s) => &s.timing,
            Node::Ad(a) => &a.timing,
            Node::Chapter(_) => &EMPTY_TIMING,
        }
    }

    pub fn timing_mut(&mut self) -> Option<&mut Timing> {
        match self {
            Node::Seq(c) | Node::Par(c) => Some(&mut c.timing),
            Node::Speech(s) => Some(&mut s.timing),
            Node::Audio(a) => Some(&mut a.timing),
            Node::Bed(b) => Some(&mut b.timing),
            Node::Pause(p) => Some(&mut p.timing),
            Node::Separator(s) => Some(&mut s.timing),
            Node::Ad(a) => Some(&mut a.timing),
            Node::Chapter(_) => None,
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.timing().id.as_deref()
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Node::Seq(_) => "seq",
            Node::Par(_) => "par",
            Node::Speech(_) => "speech",
            Node::Audio(_) => "audio",
            Node::Bed(_) => "bed",
            Node::Pause(_) => "pause",
            Node::Separator(_) => "separator",
            Node::Chapter(_) => "chapter",
            Node::Ad(_) => "ad",
        }
    }
}

static EMPTY_TIMING: Timing = Timing {
    id: None,
    begin: None,
    end: None,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndsKind {
    First,
    Last,
}

#[derive(Debug, Clone, Default)]
pub struct Mix {
    pub loudness: f64,
    pub true_peak: f64,
    pub sample_rate: u32,
    pub crossfade: f64,
    pub duck: f64,
}

impl Mix {
    pub fn with_defaults() -> Self {
        Mix {
            loudness: -16.0,
            true_peak: -1.0,
            sample_rate: 48_000,
            crossfade: 0.65,
            duck: -12.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    Mp4,
    Wav,
    Flac,
    Mp3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Aac,
    Pcm,
    Flac,
    Mp3,
}

impl Codec {
    pub fn default_for(container: FileFormat) -> Self {
        match container {
            FileFormat::Mp4 => Codec::Aac,
            FileFormat::Wav => Codec::Pcm,
            FileFormat::Flac => Codec::Flac,
            FileFormat::Mp3 => Codec::Mp3,
        }
    }

    pub fn fits(self, container: FileFormat) -> bool {
        matches!(
            (container, self),
            (FileFormat::Mp4, Codec::Aac)
                | (FileFormat::Wav, Codec::Pcm)
                | (FileFormat::Flac, Codec::Flac)
                | (FileFormat::Mp3, Codec::Mp3)
        )
    }

    pub fn lossy(self) -> bool {
        matches!(self, Codec::Aac | Codec::Mp3)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Postproduction {
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone)]
pub enum Effect {
    HighPass {
        frequency: f64,
    },
    LowPass {
        frequency: f64,
    },
    Equalizer {
        kind: EqKind,
        frequency: f64,
        gain: f64,
        q: Option<f64>,
    },
    Compressor {
        threshold: f64,
        ratio: f64,
        attack: f64,
        release: f64,
        makeup: f64,
    },
    Limiter {
        ceiling: f64,
        attack: f64,
        release: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqKind {
    Peak,
    LowShelf,
    HighShelf,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub file: String,
    pub container: FileFormat,
    pub codec: Codec,
    pub bitrate: Option<String>,
    pub channels: u8,
    pub sample_rate: Option<u32>,
    pub chapters: bool,
    pub artwork: bool,
    /// Frame size of a video output; `None` keeps the output audio-only.
    pub video: Option<(u32, u32)>,
    /// Still image for a video output; falls back to the show artwork.
    pub image: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimingMode {
    Error,
    Split,
    Off,
}

#[derive(Debug, Clone, Default)]
pub struct Priming {
    pub mode: Option<PrimingMode>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug, Clone)]
pub struct Conflict {
    pub a: String,
    pub b: String,
    pub action: Option<PrimingMode>,
}

#[derive(Debug, Clone)]
pub struct PronLayer {
    pub lang: Option<String>,
    pub rules: Vec<PronRule>,
}

#[derive(Debug, Clone)]
pub enum PronRule {
    Sub {
        wrong: String,
        say: String,
    },
    Rule {
        pattern: String,
        replace: String,
        flags: String,
    },
    SayAs {
        pattern: String,
        interpret: String,
    },
    Protect {
        term: String,
    },
}

pub type IdMap = HashMap<String, Vec<usize>>;
