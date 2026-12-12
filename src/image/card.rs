//! The local cover card: a solid square, the show name, the programme length,
//! and a generated-with footer. Drawn with fontdue, encoded to PNG with ffmpeg.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use fontdue::{Font, FontSettings};
use sha2::{Digest, Sha256};

use crate::log;
use crate::model::{Artwork, Show};

use super::{format_duration, key, relative};

pub const CARD_SIZE: u32 = 1400;
pub const CARD_COLOR: &str = "#80C460";
pub const CARD_FOOTER: &str = "Generated using PODML.org by Talkmaster.org [GPLv3]";
/// Bumped when the layout changes, so a stale cached card is not reused.
pub(super) const KEY_VERSION: &str = "2";

const TITLE_SIZE: f32 = 88.0;
const TITLE_MIN_SIZE: f32 = 48.0;
const TITLE_MAX_LINES: usize = 4;
const LINE_HEIGHT: f32 = 1.2;
const MAX_LINE_WIDTH: f32 = CARD_SIZE as f32 * 0.86;
const DURATION_SIZE: f32 = 56.0;
const FOOTER_SIZE_MAX: f32 = 72.0;
const FOOTER_SIZE_MIN: f32 = 28.0;
const FOOTER_MARGIN: f32 = 60.0;
const FOOTER_MAX_WIDTH: f32 = CARD_SIZE as f32 - 2.0 * FOOTER_MARGIN;
const WHITE: [u8; 3] = [255, 255, 255];
const GREY: [u8; 3] = [0xBB, 0xBB, 0xBB];
const DARK: [u8; 3] = [0x11, 0x11, 0x11];
const DARK_GREY: [u8; 3] = [0x33, 0x33, 0x33];

/// Serialises tests that either render a card or replace `ffmpeg` on `PATH`.
#[cfg(test)]
pub(super) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Draw the card into the image cache. A cached card is returned as is unless
/// `force` asks for a new one.
pub(super) fn generate(
    show: &Show,
    root: &Path,
    dir: &Path,
    duration: f64,
    force: bool,
) -> Result<PathBuf> {
    let color = color_of(show);
    let length = format_duration(duration);
    // The layout depends on the font, so the key has to read it before it can
    // decide whether the cached image is still valid.
    let font_path = find_font(&|name| std::env::var(name).ok())?;
    let (font, bytes) = read_font(&font_path)?;
    let key = cache_key(show, &length, &font);
    let path = dir.join(format!("{key}.png"));
    if path.exists() && !force {
        log::detail(&format!("Bildkarte aus Cache · {key}"));
        return Ok(path);
    }
    log::detail(&format!(
        "Bildkarte · {} · {length} · {color} · {key}",
        show.name
    ));
    let font = parse_font(&font_path, bytes)?;
    render(root, &path, &font, &show.name, &length, color)?;
    Ok(path)
}

/// The card rules that `check` can verify without ffmpeg.
pub(super) fn check() -> Result<()> {
    let path = find_font(&|name| std::env::var(name).ok())?;
    let (_, bytes) = read_font(&path)?;
    parse_font(&path, bytes).map(|_| ())
}

/// The resolved font and a hash of its bytes. Switching fonts or editing the
/// file in place changes the card key.
pub(super) struct FontIdentity {
    path: PathBuf,
    digest: String,
}

impl FontIdentity {
    fn new(path: &Path, bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        Self {
            path: path.to_path_buf(),
            digest: hex::encode(hasher.finalize()),
        }
    }
}

/// Read a font for its identity, without parsing the glyph tables.
pub(super) fn identity(path: &Path) -> Result<FontIdentity> {
    read_font(path).map(|(identity, _)| identity)
}

pub(super) fn cache_key(show: &Show, length: &str, font: &FontIdentity) -> String {
    key(&[
        KEY_VERSION,
        Artwork::Card.as_str(),
        &show.name,
        length,
        color_of(show),
        CARD_FOOTER,
        &font.path.to_string_lossy(),
        &font.digest,
    ])
}

fn color_of(show: &Show) -> &str {
    show.artwork_color
        .as_deref()
        .map(str::trim)
        .filter(|color| !color.is_empty())
        .unwrap_or(CARD_COLOR)
}

/// The font path from `TALKMASTER_CARD_FONT`, else the first regular system
/// font that exists. Collections (`.ttc`) are not accepted: fontdue reads a
/// single face.
pub(super) fn find_font(env: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf> {
    if let Some(value) = env("TALKMASTER_CARD_FONT").filter(|value| !value.trim().is_empty()) {
        let path = PathBuf::from(value.trim());
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("ttc"))
        {
            bail!(
                "Bildkarte: TALKMASTER_CARD_FONT ist eine .ttc-Sammlung; nötig ist eine einzelne .ttf: {}",
                path.display()
            );
        }
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "Bildkarte: TALKMASTER_CARD_FONT zeigt auf keine Datei: {}",
            path.display()
        );
    }
    for candidate in font_candidates() {
        let path = Path::new(candidate);
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
    }
    bail!("Bildkarte: keine Schriftart gefunden; setze TALKMASTER_CARD_FONT auf eine .ttf-Datei")
}

fn font_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &[
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/System/Library/Fonts/Supplemental/Verdana.ttf",
            "/System/Library/Fonts/SFNS.ttf",
        ]
    }
    #[cfg(target_os = "linux")]
    {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &[r"C:\Windows\Fonts\arial.ttf"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        &[]
    }
}

fn read_font(path: &Path) -> Result<(FontIdentity, Vec<u8>)> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("Bildkarte: Schriftart nicht lesbar: {}", path.display()))?;
    Ok((FontIdentity::new(path, &bytes), bytes))
}

fn parse_font(path: &Path, bytes: Vec<u8>) -> Result<Font> {
    Font::from_bytes(bytes, FontSettings::default()).map_err(|error| {
        anyhow!(
            "Bildkarte: Schriftart nicht lesbar ({}): {error}",
            path.display()
        )
    })
}

/// The vertical composition of the card, in pixels from the top.
pub(super) struct Layout {
    pub title_size: f32,
    pub title_lines: Vec<String>,
    pub title_top: f32,
    pub line_height: f32,
    pub duration: String,
    pub duration_top: f32,
    pub footer_size: f32,
    pub footer_top: f32,
}

impl Layout {
    pub(super) fn title_bottom(&self) -> f32 {
        self.title_top + self.line_height * self.title_lines.len() as f32
    }

    pub(super) fn duration_bottom(&self) -> f32 {
        self.duration_top + DURATION_SIZE * LINE_HEIGHT
    }

    pub(super) fn footer_bottom(&self) -> f32 {
        self.footer_top + self.footer_size * LINE_HEIGHT
    }
}

pub(super) fn layout(font: &Font, title: &str, duration: &str) -> Layout {
    let (title_size, title_lines) = fit_title(font, title);
    let line_height = title_size * LINE_HEIGHT;
    let block = line_height * title_lines.len().max(1) as f32;
    let footer_size = fit_footer(font);
    let footer_top = CARD_SIZE as f32 - FOOTER_MARGIN - footer_size * LINE_HEIGHT;
    // The title block is centred above the duration; the duration follows it,
    // and the footer keeps its margin at the bottom edge.
    let title_top = ((CARD_SIZE as f32 - block) / 2.0 - 120.0).max(140.0);
    Layout {
        title_size,
        title_lines,
        title_top,
        line_height,
        duration: duration.to_string(),
        duration_top: title_top + block + 56.0,
        footer_size,
        footer_top,
    }
}

/// The largest size at which the fixed footer stays inside the card margins,
/// never above the legibility floor.
pub(super) fn fit_footer(font: &Font) -> f32 {
    let widest = text_width(font, CARD_FOOTER, FOOTER_SIZE_MAX);
    if widest <= 0.0 {
        return FOOTER_SIZE_MAX;
    }
    (FOOTER_SIZE_MAX * FOOTER_MAX_WIDTH / widest)
        .floor()
        .clamp(FOOTER_SIZE_MIN, FOOTER_SIZE_MAX)
}

/// Wrap the title at the readable size, shrink only when one word would not
/// fit, and cut to four lines with an ellipsis. A single overlong word is
/// truncated with `…`.
pub(super) fn fit_title(font: &Font, title: &str) -> (f32, Vec<String>) {
    let words: Vec<&str> = title.split_whitespace().collect();
    if words.is_empty() {
        return (TITLE_SIZE, Vec::new());
    }
    let widest = words
        .iter()
        .map(|word| text_width(font, word, TITLE_SIZE))
        .fold(0.0_f32, f32::max);
    let mut size = TITLE_SIZE;
    if widest > MAX_LINE_WIDTH {
        size = (TITLE_SIZE * MAX_LINE_WIDTH / widest)
            .floor()
            .clamp(TITLE_MIN_SIZE, TITLE_SIZE);
    }
    let mut lines = wrap(font, &words, size);
    for line in &mut lines {
        if text_width(font, line, size) > MAX_LINE_WIDTH {
            *line = ellipsize(font, line, size);
        }
    }
    if lines.len() > TITLE_MAX_LINES {
        lines.truncate(TITLE_MAX_LINES);
        if let Some(last) = lines.last_mut() {
            *last = ellipsize(font, last, size);
        }
    }
    (size, lines)
}

fn wrap(font: &Font, words: &[&str], size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in words {
        if current.is_empty() {
            current = (*word).to_string();
            continue;
        }
        let candidate = format!("{current} {word}");
        if text_width(font, &candidate, size) <= MAX_LINE_WIDTH {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current = (*word).to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn ellipsize(font: &Font, text: &str, size: f32) -> String {
    let suffix = "…";
    let suffix_width = text_width(font, suffix, size);
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        if text_width(font, &candidate, size) + suffix_width > MAX_LINE_WIDTH {
            break;
        }
        out = candidate;
    }
    out.push_str(suffix);
    out
}

fn text_width(font: &Font, text: &str, size: f32) -> f32 {
    text.chars()
        .map(|ch| font.metrics(ch, size).advance_width)
        .sum()
}

fn ascent(font: &Font, size: f32) -> f32 {
    font.horizontal_line_metrics(size)
        .map(|metrics| metrics.ascent)
        .unwrap_or(size * 0.8)
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn filled(width: usize, height: usize, color: [u8; 3]) -> Self {
        let mut pixels = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            pixels.extend_from_slice(&color);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Alpha-blend one glyph bitmap. Coordinates are the bitmap's top-left.
    fn blend(&mut self, x: i32, y: i32, width: usize, height: usize, alpha: &[u8], color: [u8; 3]) {
        for row in 0..height {
            for col in 0..width {
                let px = x + col as i32;
                let py = y + row as i32;
                if px < 0 || py < 0 || px as usize >= self.width || py as usize >= self.height {
                    continue;
                }
                let a = alpha[row * width + col] as u32;
                if a == 0 {
                    continue;
                }
                let index = (py as usize * self.width + px as usize) * 3;
                for channel in 0..3 {
                    let dst = self.pixels[index + channel] as u32;
                    let src = color[channel] as u32;
                    self.pixels[index + channel] = ((src * a + dst * (255 - a)) / 255) as u8;
                }
            }
        }
    }

    fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.extend_from_slice(&self.pixels);
        out
    }
}

fn draw_text(
    canvas: &mut Canvas,
    font: &Font,
    text: &str,
    size: f32,
    baseline: f32,
    color: [u8; 3],
) {
    let width = text_width(font, text, size);
    let mut pen = (canvas.width as f32 - width) / 2.0;
    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, size);
        if metrics.width > 0 && metrics.height > 0 {
            let x = pen.round() as i32 + metrics.xmin;
            let y = baseline.round() as i32 - metrics.ymin - metrics.height as i32;
            canvas.blend(x, y, metrics.width, metrics.height, &bitmap, color);
        }
        pen += metrics.advance_width;
    }
}

fn render(
    root: &Path,
    path: &Path,
    font: &Font,
    title: &str,
    duration: &str,
    color: &str,
) -> Result<()> {
    let background = parse_color(color)?;
    let (title_color, footer_color) = text_colors(background);
    let layout = layout(font, title, duration);
    let size = CARD_SIZE as usize;
    let mut canvas = Canvas::filled(size, size, background);

    let title_ascent = ascent(font, layout.title_size);
    for (index, line) in layout.title_lines.iter().enumerate() {
        let baseline = layout.title_top + title_ascent + index as f32 * layout.line_height;
        draw_text(
            &mut canvas,
            font,
            line,
            layout.title_size,
            baseline,
            title_color,
        );
    }
    draw_text(
        &mut canvas,
        font,
        &layout.duration,
        DURATION_SIZE,
        layout.duration_top + ascent(font, DURATION_SIZE),
        title_color,
    );
    draw_text(
        &mut canvas,
        font,
        CARD_FOOTER,
        layout.footer_size,
        layout.footer_top + ascent(font, layout.footer_size),
        footer_color,
    );

    convert(root, path, &canvas)
}

/// White text on a dark card, near-black on the light green default.
fn text_colors(background: [u8; 3]) -> ([u8; 3], [u8; 3]) {
    let luma =
        (2126 * background[0] as u32 + 7152 * background[1] as u32 + 722 * background[2] as u32)
            / 10_000;
    if luma > 150 {
        (DARK, DARK_GREY)
    } else {
        (WHITE, GREY)
    }
}

/// Write a PPM and let ffmpeg encode the PNG. ffmpeg only does the container
/// work here; no filter and no fontconfig is involved.
fn convert(root: &Path, path: &Path, canvas: &Canvas) -> Result<()> {
    let pid = std::process::id();
    let ppm = path.with_extension(format!("{pid}.tmp.ppm"));
    let partial = path.with_extension(format!("{pid}.tmp.png"));
    std::fs::write(&ppm, canvas.ppm())
        .with_context(|| format!("Bildkarte: PPM nicht schreibbar: {}", ppm.display()))?;
    let args = convert_args(&relative(root, &ppm)?, &relative(root, &partial)?);
    log::trace(&format!("ffmpeg {}", args.join(" ")));
    let output = Command::new("ffmpeg")
        .current_dir(root)
        .args(&args)
        .output()
        .map_err(|error| {
            let _ = std::fs::remove_file(&ppm);
            anyhow::Error::new(error).context("Bildkarte: ffmpeg nicht ausführbar")
        })?;
    let _ = std::fs::remove_file(&ppm);
    if !output.status.success() {
        let _ = std::fs::remove_file(&partial);
        bail!(
            "Bildkarte scheitert (ffmpeg): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    std::fs::rename(&partial, path)
        .with_context(|| format!("Bildkarte nicht ablegbar: {}", path.display()))?;
    Ok(())
}

pub(super) fn convert_args(ppm: &Path, png: &Path) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        ppm.display().to_string(),
        png.display().to_string(),
    ]
}

fn parse_color(value: &str) -> Result<[u8; 3]> {
    let invalid = || anyhow!("Bildkarte: Farbe ist nicht #rrggbb: {value}");
    let hex = value.trim().strip_prefix('#').ok_or_else(invalid)?;
    let bytes = hex.as_bytes();
    if bytes.len() != 6 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(invalid());
    }
    let channel =
        |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).map_err(|_| invalid());
    Ok([channel(0)?, channel(2)?, channel(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_font() -> Font {
        let path = find_font(&|_| None).expect("keine Systemschriftart gefunden");
        let (_, bytes) = read_font(&path).unwrap();
        parse_font(&path, bytes).unwrap()
    }

    #[test]
    fn short_title_is_one_line() {
        let font = test_font();
        let (size, lines) = fit_title(&font, "Zwei Mikrofone");
        assert_eq!(size, TITLE_SIZE);
        assert_eq!(lines, vec!["Zwei Mikrofone".to_string()]);
    }

    #[test]
    fn long_title_wraps_every_line_inside_the_limit() {
        let font = test_font();
        let title = "Ein ziemlich langer Titel über zwei Mikrofone, einen warmen Tisch \
                     und die Kunst des Zuhörens am späten Abend";
        let (_, lines) = fit_title(&font, title);
        assert!(lines.len() > 1, "{lines:?}");
        assert!(lines.len() <= TITLE_MAX_LINES, "{lines:?}");
        for line in &lines {
            let width = text_width(&font, line, TITLE_SIZE);
            assert!(width <= MAX_LINE_WIDTH, "{line:?} ist {width} breit");
        }
    }

    #[test]
    fn a_single_overlong_word_is_truncated_with_an_ellipsis() {
        let font = test_font();
        let (size, lines) = fit_title(&font, &"x".repeat(120));
        assert_eq!(lines.len(), 1);
        assert_eq!(size, TITLE_MIN_SIZE);
        assert!(lines[0].ends_with('…'), "{:?}", lines[0]);
        assert!(text_width(&font, &lines[0], size) <= MAX_LINE_WIDTH);
    }

    #[test]
    fn more_than_four_lines_ends_with_an_ellipsis() {
        let font = test_font();
        let (_, lines) = fit_title(&font, &"Wort ".repeat(120));
        assert_eq!(lines.len(), TITLE_MAX_LINES);
        assert!(lines.last().unwrap().ends_with('…'), "{lines:?}");
    }

    #[test]
    fn the_title_block_does_not_collide_with_the_duration() {
        let font = test_font();
        let overlong = "x".repeat(120);
        for title in [
            "Kurz",
            "Ein längerer Titel über zwei Mikrofone und einen warmen Tisch am Abend",
            overlong.as_str(),
        ] {
            let layout = layout(&font, title, "12:34");
            assert!(
                layout.title_bottom() + 40.0 <= layout.duration_top,
                "{title}: Titel endet bei {}, Dauer beginnt bei {}",
                layout.title_bottom(),
                layout.duration_top
            );
            assert!(
                layout.duration_bottom() + 20.0 <= layout.footer_top,
                "{title}: Dauer endet bei {}, Hinweis beginnt bei {}",
                layout.duration_bottom(),
                layout.footer_top
            );
        }
    }

    #[test]
    fn the_default_card_is_green_with_the_gpl_footer() {
        assert_eq!(CARD_COLOR, "#80C460");
        assert_eq!(
            CARD_FOOTER,
            "Generated using PODML.org by Talkmaster.org [GPLv3]"
        );
        let background = parse_color(CARD_COLOR).unwrap();
        assert_eq!(text_colors(background), (DARK, DARK_GREY));
        assert_eq!(text_colors([0x11, 0x11, 0x11]), (WHITE, GREY));
    }

    #[test]
    fn the_footer_fills_the_width_and_keeps_its_margin() {
        let font = test_font();
        for title in [
            "Kurz",
            "Ein Titel über zwei Mikrofone und einen warmen Tisch",
        ] {
            let layout = layout(&font, title, "12:34");
            let width = text_width(&font, CARD_FOOTER, layout.footer_size);
            assert!(
                width <= FOOTER_MAX_WIDTH,
                "{title}: Fußzeile ist {width} breit, erlaubt sind {FOOTER_MAX_WIDTH}"
            );
            assert!(
                width >= FOOTER_MAX_WIDTH * 0.9,
                "{title}: Fußzeile füllt nur {width} von {FOOTER_MAX_WIDTH}"
            );
            assert!(layout.footer_size >= FOOTER_SIZE_MIN);
            assert!(layout.footer_top > layout.duration_bottom(), "{title}");
            assert!(
                layout.footer_bottom() <= CARD_SIZE as f32 - FOOTER_MARGIN + 0.01,
                "{title}: Fußzeile endet bei {}",
                layout.footer_bottom()
            );
        }
    }

    #[test]
    fn the_key_covers_layout_title_length_colour_variant_and_font() {
        let font = font_identity("/System/Library/Fonts/Supplemental/Arial.ttf", "aa");
        let base = cache_key(&probe_show("Titel", None), "1:00", &font);
        assert_eq!(base, cache_key(&probe_show("Titel", None), "1:00", &font));
        assert_ne!(base, cache_key(&probe_show("Anderer", None), "1:00", &font));
        assert_ne!(base, cache_key(&probe_show("Titel", None), "2:00", &font));
        assert_ne!(
            base,
            cache_key(&probe_show("Titel", Some("#222222")), "1:00", &font)
        );
        // A different font path or a different font file changes the key.
        assert_ne!(
            base,
            cache_key(
                &probe_show("Titel", None),
                "1:00",
                &font_identity("/System/Library/Fonts/Supplemental/Verdana.ttf", "aa")
            )
        );
        assert_ne!(
            base,
            cache_key(
                &probe_show("Titel", None),
                "1:00",
                &font_identity("/System/Library/Fonts/Supplemental/Arial.ttf", "bb")
            )
        );
        assert_eq!(base.len(), 16);
        assert_ne!(
            base,
            key(&[
                "andere-version",
                Artwork::Card.as_str(),
                "Titel",
                "1:00",
                CARD_COLOR,
                CARD_FOOTER,
                "/System/Library/Fonts/Supplemental/Arial.ttf",
                "aa"
            ])
        );
    }

    #[test]
    fn a_changed_font_file_changes_the_key_at_the_same_path() {
        let dir = std::env::temp_dir().join(format!("talkmaster-font-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probe.ttf");
        let show = probe_show("Titel", None);
        std::fs::write(&path, b"first font").unwrap();
        let before = cache_key(&show, "1:00", &identity(&path).unwrap());
        std::fs::write(&path, b"second font").unwrap();
        let after = identity(&path).unwrap();
        assert_ne!(before, cache_key(&show, "1:00", &after));
        assert_eq!(
            cache_key(&show, "1:00", &after),
            cache_key(&show, "1:00", &identity(&path).unwrap())
        );
    }

    fn probe_show(title: &str, color: Option<&str>) -> Show {
        Show {
            name: title.to_string(),
            kind: None,
            artwork: Some("card".to_string()),
            artwork_credit: None,
            artwork_copyright: None,
            artwork_source: None,
            artwork_prompt: None,
            artwork_provider: None,
            artwork_model: None,
            artwork_color: color.map(str::to_string),
            author: None,
            category: None,
            link: None,
        }
    }

    fn font_identity(path: &str, digest: &str) -> FontIdentity {
        FontIdentity {
            path: PathBuf::from(path),
            digest: digest.to_string(),
        }
    }

    #[test]
    fn the_explicit_font_wins_and_bad_paths_are_named() {
        let dir = std::env::temp_dir().join(format!("talkmaster-font-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probe.ttf");
        std::fs::write(&path, b"not a font").unwrap();
        assert_eq!(
            find_font(&|name| {
                (name == "TALKMASTER_CARD_FONT").then(|| path.display().to_string())
            })
            .unwrap(),
            path
        );
        let error = find_font(&|name| {
            (name == "TALKMASTER_CARD_FONT").then(|| "/gibt/es/nicht.ttf".to_string())
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("TALKMASTER_CARD_FONT"), "{error}");
        let error = find_font(&|name| {
            (name == "TALKMASTER_CARD_FONT").then(|| "/gibt/es/nicht.ttc".to_string())
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains(".ttc"), "{error}");
    }

    #[test]
    fn colours_are_parsed_and_rejected() {
        assert_eq!(parse_color("#1d2a35").unwrap(), [0x1d, 0x2a, 0x35]);
        assert!(parse_color("red").is_err());
        assert!(parse_color("#12345").is_err());
        assert!(parse_color("#12345g").is_err());
    }

    #[test]
    fn the_ppm_header_is_binary_rgb() {
        let canvas = Canvas::filled(4, 3, [1, 2, 3]);
        let ppm = canvas.ppm();
        assert!(ppm.starts_with(b"P6\n4 3\n255\n"), "{:?}", &ppm[..12]);
        assert_eq!(ppm.len(), 11 + 4 * 3 * 3);
        assert_eq!(&ppm[11..14], &[1, 2, 3]);
    }

    #[test]
    fn convert_args_pass_through_ffmpeg() {
        let args = convert_args(
            Path::new(".talkmaster/cache/images/x.tmp.ppm"),
            Path::new(".talkmaster/cache/images/x.tmp.png"),
        );
        assert_eq!(args[0], "-hide_banner");
        assert_eq!(args[4], "-i");
        assert_eq!(args[5], ".talkmaster/cache/images/x.tmp.ppm");
        assert_eq!(args[6], ".talkmaster/cache/images/x.tmp.png");
    }

    #[test]
    fn a_real_font_renders_a_card() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        if Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_err()
        {
            eprintln!("übersprungen: kein ffmpeg");
            return;
        }
        if find_font(&|_| None).is_err() {
            eprintln!("übersprungen: keine Schriftart");
            return;
        }
        let root = std::env::temp_dir().join(format!("talkmaster-card-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let show = Show {
            name: "Interview: 'talk' 100% \\ fertig".to_string(),
            kind: None,
            artwork: Some("card".to_string()),
            artwork_credit: None,
            artwork_copyright: None,
            artwork_source: None,
            artwork_prompt: None,
            artwork_provider: None,
            artwork_model: None,
            artwork_color: Some("#1d2a35".to_string()),
            author: None,
            category: None,
            link: None,
        };
        let path = generate(&show, &root, &root, 61.0, false).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"), "keine PNG-Datei");
        assert!(bytes.len() > 1000);
    }
}
