// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Motion-text templates: a folder holding `template.toml`, the fonts and
//! icons it draws, and the painter that turns one placed instance into a
//! picture for each moment of its clip.
//!
//! A template is a composition: text, shapes and icons, each with a rest
//! pose and an entrance, an exit and a loop. The person who places one
//! edits only the slots the package publishes. Preview and export both
//! call [`paint`], so a still frame and the file match.
//!
//! Built-in packages live under `motion-texts/` beside this crate. Ones a
//! user installs are folders under [`AppDirs::motion_texts`]. The id
//! `concat.` is reserved for the built-ins.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use concat_core::motion::{Cycle, Move, Pose};
use concat_doc::model::{
    Color, MotionSlot, MotionText, MotionValue, ShapeKind, ShapeStyle, TextAlign, Title,
};
use concat_text::{Align, Fonts, TitleRun, TitleStyle};
use serde::Deserialize;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use crate::dirs::AppDirs;
use crate::titles;

/// The package format this build reads.
pub const FORMAT: u32 = 1;

/// The author of the templates that ship with the app.
pub const BUILTIN_AUTHOR: &str = "concat";

const BUILTIN_LETTER: &str = include_str!("../motion-texts/concat.letter-pop/template.toml");
const BUILTIN_LOWER: &str = include_str!("../motion-texts/concat.lower-third/template.toml");
const BUILTIN_ICON: &str = include_str!("../motion-texts/concat.icon-title/template.toml");
const BUILTIN_MARK: &[u8] = include_bytes!("../motion-texts/concat.icon-title/mark.png");

/// One template, ready to place and to paint.
#[derive(Clone, Debug)]
pub struct MotionPackage {
    /// `author.name`.
    pub id: String,
    /// The name a card shows.
    pub name: String,
    /// The motion in full: path, timing, easing, opacity, deformation, and
    /// the moment the template suits. A caller choosing a template reads this.
    pub note: String,
    /// Where the template is used: `title`, `intro`, `outro`, `lower-third`, and the like.
    pub tags: Vec<String>,
    /// Extra words a search finds the template by.
    pub keywords: Vec<String>,
    /// The package version an instance records.
    pub version: u32,
    /// Designed length, seconds.
    pub duration: f64,
    /// Designed entrance, seconds.
    pub enter: f64,
    /// Designed exit, seconds.
    pub exit: f64,
    /// Published controls, in order.
    pub slots: Vec<Slot>,
    /// Layers, back to front.
    pub layers: Vec<Layer>,
    /// Folder it was read from, for an installed package.
    pub folder: Option<PathBuf>,
    /// Icon files, by the name the layer wrote.
    pub icons: BTreeMap<String, Vec<u8>>,
    /// A font file beside the package, if it named one.
    pub font: Option<PathBuf>,
}

/// One published control.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Key stored on the instance.
    pub key: String,
    /// What the inspector calls it.
    pub name: String,
    /// Text, colour or size.
    pub kind: SlotKind,
    /// Layers this slot writes.
    pub layers: Vec<String>,
    /// The value a new instance starts with.
    pub default: MotionValue,
}

/// What a slot edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// Words.
    Text,
    /// A colour on every bound layer.
    Color,
    /// A size factor.
    Size,
}

/// One layer of the composition.
#[derive(Clone, Debug)]
pub struct Layer {
    /// Name slots bind to.
    pub id: String,
    /// Across from centre, a share of the frame's width.
    pub x: f64,
    /// Down from centre, a share of the frame's height.
    pub y: f64,
    /// What is drawn.
    pub kind: LayerKind,
    /// Entrance move name, or none.
    pub enter: Option<Move>,
    /// Exit move name, or none.
    pub exit: Option<Move>,
    /// Loop, or none.
    pub cycle: Option<Cycle>,
    /// Loop length, seconds.
    pub cycle_seconds: f64,
    /// What staggers: the block, each word, or each glyph.
    pub unit: Unit,
    /// Seconds between units.
    pub stagger: f64,
}

/// What a layer draws.
#[derive(Clone, Debug)]
pub enum LayerKind {
    /// Words in a title look.
    Text(Title),
    /// A figure.
    Shape(ShapeStyle),
    /// A PNG in the package.
    Icon {
        /// File name inside the package.
        file: String,
        /// Width as a share of frame height.
        width: f64,
        /// Height as a share of frame height.
        height: f64,
    },
}

/// How a text layer's entrance is split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Unit {
    /// The whole block moves together.
    #[default]
    Block,
    /// Each word.
    Word,
    /// Each glyph.
    Glyph,
}

/// Why a package was not loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageError {
    /// The id, where the file got that far.
    pub id: Option<String>,
    /// What is wrong.
    pub message: String,
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.id {
            Some(id) => write!(f, "motion text {id}: {}", self.message),
            None => write!(f, "motion text: {}", self.message),
        }
    }
}

impl std::error::Error for PackageError {}

/// A painted frame of one instance.
#[derive(Clone, Debug)]
pub struct Painted {
    /// PNG of the canvas.
    pub png: Vec<u8>,
    /// Straight RGBA.
    pub rgba: Vec<u8>,
    /// Canvas width.
    pub width: u32,
    /// Canvas height.
    pub height: u32,
    /// Ink width.
    pub block_width: u32,
    /// Ink height.
    pub block_height: u32,
    /// Ink centre from the canvas centre.
    pub block_dx: i32,
    /// The same down.
    pub block_dy: i32,
}

/// One share of a clip: a still while nothing inside moves, or one frame
/// while something does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Share {
    /// Start, as a fraction of the clip.
    pub from: f64,
    /// End, as a fraction of the clip.
    pub to: f64,
    /// Seconds into the clip this share is painted at.
    pub at: f64,
}

/// The templates that ship with the app.
pub fn builtins() -> &'static [MotionPackage] {
    static BUILTINS: OnceLock<Vec<MotionPackage>> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        let mut icon = MotionPackage::parse(BUILTIN_ICON, true).expect("built-in icon title");
        icon.icons
            .insert("mark.png".to_owned(), BUILTIN_MARK.to_vec());
        vec![
            MotionPackage::parse(BUILTIN_LETTER, true).expect("built-in letter pop"),
            MotionPackage::parse(BUILTIN_LOWER, true).expect("built-in lower third"),
            icon,
        ]
    })
}

/// Every template: built-ins, then those installed under `dirs`.
pub fn all(dirs: &AppDirs) -> Vec<MotionPackage> {
    type Held = (PathBuf, Option<SystemTime>, Vec<MotionPackage>);
    static HELD: Mutex<Option<Held>> = Mutex::new(None);
    let dir = dirs.motion_texts();
    let stamp = std::fs::metadata(&dir)
        .and_then(|meta| meta.modified())
        .ok();
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((was, when, packages)) = held.as_ref()
        && *was == dir
        && *when == stamp
    {
        return packages.clone();
    }
    let (installed, errors) = load_dir(&dir);
    for error in errors {
        log::warn!("{error}");
    }
    let mut packages = builtins().to_vec();
    for package in installed {
        if packages.iter().any(|held| held.id == package.id) {
            log::warn!("motion text {}: another package has this id", package.id);
            continue;
        }
        packages.push(package);
    }
    *held = Some((dir, stamp, packages.clone()));
    packages
}

/// The template `id`, if it is here.
pub fn find(dirs: &AppDirs, id: &str) -> Option<MotionPackage> {
    all(dirs).into_iter().find(|package| package.id == id)
}

/// Every package under `dir`, and why each folder that is not one failed.
pub fn load_dir(dir: &Path) -> (Vec<MotionPackage>, Vec<PackageError>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut folders: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("template.toml").is_file())
        .collect();
    folders.sort();
    let (mut packages, mut errors) = (Vec::new(), Vec::new());
    for folder in folders {
        match MotionPackage::from_folder(&folder) {
            Ok(package)
                if packages
                    .iter()
                    .any(|held: &MotionPackage| held.id == package.id) =>
            {
                errors.push(PackageError {
                    message: format!("{}: another folder has this id", folder.display()),
                    id: Some(package.id),
                });
            }
            Ok(package) => packages.push(package),
            Err(error) => errors.push(error),
        }
    }
    (packages, errors)
}

/// Faults in the package at `folder`, empty when it is fit to share.
/// `library` allows the `concat` author.
pub fn check_folder(folder: &Path, library: bool) -> Vec<String> {
    match MotionPackage::from_folder_as(folder, library) {
        Ok(_) => Vec::new(),
        Err(error) => vec![error.to_string()],
    }
}

/// A new instance of `package`, with its published defaults.
pub fn instance(package: &MotionPackage) -> MotionText {
    MotionText {
        template: package.id.clone(),
        version: package.version,
        slots: package
            .slots
            .iter()
            .map(|slot| MotionSlot {
                key: slot.key.clone(),
                value: slot.default.clone(),
            })
            .collect(),
    }
}

/// Designed length of `id`, or the usual title length.
pub fn duration_of(dirs: &AppDirs, id: &str) -> f64 {
    find(dirs, id).map_or(3.0, |package| package.duration)
}

/// Shares of a clip of `length` seconds at `fps`. A missing package is one
/// still. Entrance and exit keep their designed lengths; a shorter clip
/// scales both. The hold between them is one still.
pub fn shares(package: Option<&MotionPackage>, length: f64, fps: f64) -> Vec<Share> {
    let length = length.max(1.0 / fps.max(1.0));
    let Some(package) = package else {
        return vec![Share {
            from: 0.0,
            to: 1.0,
            at: 0.0,
        }];
    };
    let looping = package.layers.iter().any(|layer| layer.cycle.is_some());
    let (enter, exit) = spans(package, length);
    if looping || (enter <= 0.0 && exit <= 0.0) {
        if !looping {
            return vec![Share {
                from: 0.0,
                to: 1.0,
                at: 0.0,
            }];
        }
        return frame_shares(0.0, length, length, fps);
    }
    let mut out = Vec::new();
    if enter > 0.0 {
        out.extend(frame_shares(0.0, enter, length, fps));
    }
    let hold_from = enter;
    let hold_to = (length - exit).max(hold_from);
    if hold_to - hold_from > 1e-6 {
        out.push(Share {
            from: hold_from / length,
            to: hold_to / length,
            at: hold_from,
        });
    }
    if exit > 0.0 {
        out.extend(frame_shares(hold_to, length, length, fps));
    }
    if out.is_empty() {
        out.push(Share {
            from: 0.0,
            to: 1.0,
            at: 0.0,
        });
    }
    out
}

/// Paints `text` at `time` seconds into a clip of `length` seconds.
pub fn paint(
    fonts: &Fonts,
    dirs: &AppDirs,
    text: &MotionText,
    width: u32,
    height: u32,
    time: f64,
    length: f64,
) -> Result<Painted, String> {
    let package = find(dirs, &text.template);
    let mut canvas = Pixmap::new(width.max(1), height.max(1))
        .ok_or_else(|| "the frame is too large to paint".to_owned())?;
    match package {
        Some(package) => {
            let layers = resolved(&package, text);
            let (enter, exit) = spans(&package, length);
            for layer in &layers {
                draw_layer(
                    &mut canvas,
                    fonts,
                    &package,
                    layer,
                    width,
                    height,
                    time,
                    length,
                    enter,
                    exit,
                )?;
            }
        }
        None => placeholder(&mut canvas, fonts, &text.template, width, height)?,
    }
    let rgba = straight(&canvas);
    let png = encode(&rgba, canvas.width(), canvas.height())?;
    let (block_width, block_height, block_dx, block_dy) =
        ink_box(&rgba, canvas.width(), canvas.height());
    Ok(Painted {
        png,
        rgba,
        width: canvas.width(),
        height: canvas.height(),
        block_width,
        block_height,
        block_dx,
        block_dy,
    })
}

/// Entrance and exit lengths on a clip of `length` seconds.
pub fn spans(package: &MotionPackage, length: f64) -> (f64, f64) {
    let enter = package.enter.max(0.0);
    let exit = package.exit.max(0.0);
    let sum = enter + exit;
    if sum <= 0.0 || length >= sum {
        (enter.min(length), exit.min(length))
    } else {
        let scale = length / sum;
        (enter * scale, exit * scale)
    }
}

impl MotionPackage {
    /// The package `source` describes.
    pub fn parse(source: &str, builtin: bool) -> Result<MotionPackage, PackageError> {
        let file: File = toml::from_str(source).map_err(|error| PackageError {
            id: None,
            message: error.to_string(),
        })?;
        let id = file.template.id.clone();
        let fail = |message: String| PackageError {
            id: Some(id.clone()),
            message,
        };
        if file.format > FORMAT {
            return Err(fail(format!(
                "written for a newer Concat (format {}); this one reads format {FORMAT}",
                file.format
            )));
        }
        if file.format == 0 {
            return Err(fail("`format` starts at 1".to_owned()));
        }
        let well_named = id.split_once('.').is_some_and(|(author, name)| {
            let part = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
            };
            part(author) && part(name)
        });
        if !well_named {
            return Err(fail(format!(
                "`{id}` is not an id: `author.name`, lower-case letters, digits and dashes"
            )));
        }
        if !builtin && id.starts_with("concat.") {
            return Err(fail(
                "`concat.` is the author of the templates that ship with the app".to_owned(),
            ));
        }
        if file.template.name.trim().is_empty() {
            return Err(fail("`[template]` needs `name`".to_owned()));
        }
        if file.layer.is_empty() {
            return Err(fail("a template has at least one layer".to_owned()));
        }
        let mut ids = Vec::new();
        let mut layers = Vec::new();
        for layer in file.layer {
            if layer.id.trim().is_empty() || ids.iter().any(|held| held == &layer.id) {
                return Err(fail(format!("layer `{}` is missing or repeated", layer.id)));
            }
            ids.push(layer.id.clone());
            layers.push(layer.layer().map_err(&fail)?);
        }
        let mut keys = Vec::new();
        let mut slots = Vec::new();
        for slot in file.slot {
            if slot.key.trim().is_empty() || keys.iter().any(|held| held == &slot.key) {
                return Err(fail(format!("slot `{}` is missing or repeated", slot.key)));
            }
            keys.push(slot.key.clone());
            let bound = if slot.layers.is_empty() {
                slot.layer.clone().into_iter().collect()
            } else {
                slot.layers.clone()
            };
            if bound.is_empty() {
                return Err(fail(format!("slot `{}` names no layer", slot.key)));
            }
            for layer in &bound {
                if !ids.iter().any(|held| held == layer) {
                    return Err(fail(format!(
                        "slot `{}` names layer `{layer}`, which the template has not",
                        slot.key
                    )));
                }
            }
            slots.push(slot.slot(bound).map_err(&fail)?);
        }
        let tags = clean_words(&file.template.tags, "tag").map_err(&fail)?;
        let keywords = clean_words(&file.template.keywords, "keyword").map_err(&fail)?;
        Ok(MotionPackage {
            id,
            name: file.template.name,
            note: file.template.note.trim().to_owned(),
            tags,
            keywords,
            version: file.template.version.max(1),
            duration: file.template.duration.max(0.2),
            enter: file.template.enter.max(0.0),
            exit: file.template.exit.max(0.0),
            slots,
            layers,
            folder: None,
            icons: BTreeMap::new(),
            font: None,
        })
    }

    /// The package in `folder`.
    pub fn from_folder(folder: &Path) -> Result<MotionPackage, PackageError> {
        Self::from_folder_as(folder, false)
    }

    /// The package in `folder`. `library` allows the `concat` author, as
    /// the templates that ship with the app are read.
    pub fn from_folder_as(folder: &Path, library: bool) -> Result<MotionPackage, PackageError> {
        let path = folder.join("template.toml");
        let source = std::fs::read_to_string(&path).map_err(|error| PackageError {
            id: None,
            message: format!("{}: {error}", path.display()),
        })?;
        let mut package = MotionPackage::parse(&source, library).map_err(|error| PackageError {
            message: format!("{}: {}", path.display(), error.message),
            ..error
        })?;
        for layer in &package.layers {
            if let LayerKind::Icon { file, .. } = &layer.kind {
                let path = inside(folder, file).map_err(|message| PackageError {
                    id: Some(package.id.clone()),
                    message,
                })?;
                let bytes = std::fs::read(&path).map_err(|error| PackageError {
                    id: Some(package.id.clone()),
                    message: format!("{}: {error}", path.display()),
                })?;
                package.icons.insert(file.clone(), bytes);
            }
        }
        if let Some(font) = font_name(&source) {
            let path = inside(folder, &font).map_err(|message| PackageError {
                id: Some(package.id.clone()),
                message,
            })?;
            if !path.is_file() {
                return Err(PackageError {
                    id: Some(package.id.clone()),
                    message: format!("{}: the font is not in the package", path.display()),
                });
            }
            package.font = Some(path);
        }
        package.folder = Some(folder.to_path_buf());
        Ok(package)
    }
}

#[derive(Deserialize)]
struct File {
    format: u32,
    template: Head,
    #[serde(default)]
    slot: Vec<SlotForm>,
    #[serde(default)]
    layer: Vec<LayerForm>,
    font: Option<String>,
}

#[derive(Deserialize)]
struct Head {
    id: String,
    name: String,
    /// What the motion does. Absent on an older package.
    #[serde(default)]
    note: String,
    /// Usage labels. Absent on an older package.
    #[serde(default)]
    tags: Vec<String>,
    /// Extra search words. Absent on an older package.
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default = "one")]
    version: u32,
    #[serde(default = "three")]
    duration: f64,
    #[serde(default)]
    enter: f64,
    #[serde(default)]
    exit: f64,
}

fn one() -> u32 {
    1
}

/// Trimmed, lower-case, and with the blanks dropped. A label with a space
/// is two words a search cannot tell from two labels.
fn clean_words(words: &[String], what: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for word in words {
        let word = word.trim().to_lowercase();
        if word.is_empty() {
            continue;
        }
        if word.chars().any(char::is_whitespace) {
            return Err(format!("a {what} is one word: `{word}`"));
        }
        if !out.iter().any(|held| held == &word) {
            out.push(word);
        }
    }
    Ok(out)
}

/// Whether every word of `query`, in lower case, is in the template's name,
/// id, note, tags or keywords. An empty query matches every template.
pub fn found_by(package: &MotionPackage, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let mut about = vec![
        package.name.to_lowercase(),
        package.id.to_lowercase(),
        package.note.to_lowercase(),
    ];
    about.extend(package.tags.iter().cloned());
    about.extend(package.keywords.iter().map(|word| word.to_lowercase()));
    query
        .split_whitespace()
        .all(|word| about.iter().any(|text| text.contains(word)))
}
fn three() -> f64 {
    3.0
}

#[derive(Deserialize)]
struct SlotForm {
    key: String,
    kind: String,
    #[serde(default)]
    name: String,
    default: toml::Value,
    layer: Option<String>,
    #[serde(default)]
    layers: Vec<String>,
}

impl SlotForm {
    fn slot(self, layers: Vec<String>) -> Result<Slot, String> {
        let kind = match self.kind.as_str() {
            "text" => SlotKind::Text,
            "color" => SlotKind::Color,
            "size" => SlotKind::Size,
            other => {
                return Err(format!(
                    "slot `{}`: `{other}` is not text, color or size",
                    self.key
                ));
            }
        };
        let default = match (kind, &self.default) {
            (SlotKind::Text, toml::Value::String(text)) => MotionValue::Text(text.clone()),
            (SlotKind::Color, toml::Value::String(text)) => MotionValue::Color(
                parse_color(text)
                    .ok_or_else(|| format!("slot `{}`: `{text}` is not a colour", self.key))?,
            ),
            (SlotKind::Size, toml::Value::Float(size)) => MotionValue::Size(*size),
            (SlotKind::Size, toml::Value::Integer(size)) => MotionValue::Size(*size as f64),
            _ => {
                return Err(format!(
                    "slot `{}`: the default does not match its kind",
                    self.key
                ));
            }
        };
        if let MotionValue::Size(size) = default
            && !(size.is_finite() && size > 0.0)
        {
            return Err(format!("slot `{}`: a size is above zero", self.key));
        }
        Ok(Slot {
            name: if self.name.trim().is_empty() {
                self.key.clone()
            } else {
                self.name
            },
            key: self.key,
            kind,
            layers,
            default,
        })
    }
}

#[derive(Deserialize)]
struct LayerForm {
    id: String,
    kind: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    text: Option<String>,
    size: Option<f64>,
    weight: Option<f64>,
    color: Option<String>,
    align: Option<String>,
    shadow: Option<bool>,
    /// Longest line before the words wrap, a share of the frame's width.
    max_width: Option<f64>,
    font: Option<String>,
    shape: Option<String>,
    width: Option<f64>,
    height: Option<f64>,
    fill: Option<String>,
    corner: Option<f64>,
    file: Option<String>,
    enter: Option<String>,
    exit: Option<String>,
    #[serde(rename = "loop")]
    cycle: Option<String>,
    #[serde(default = "one_second")]
    loop_seconds: f64,
    unit: Option<String>,
    #[serde(default)]
    stagger: f64,
}

fn one_second() -> f64 {
    1.0
}

impl LayerForm {
    fn layer(self) -> Result<Layer, String> {
        let kind = match self.kind.as_str() {
            "text" => {
                let fallback = Title::default();
                let title = Title {
                    content: self.text.clone().unwrap_or_else(|| "Title".to_owned()),
                    font_size: self.size.unwrap_or(fallback.font_size),
                    font_weight: self.weight.unwrap_or(fallback.font_weight),
                    color: match &self.color {
                        Some(color) => parse_color(color).ok_or_else(|| {
                            format!("layer `{}`: `{color}` is not a colour", self.id)
                        })?,
                        None => fallback.color,
                    },
                    align: match self.align.as_deref() {
                        Some("left") => TextAlign::Left,
                        Some("right") => TextAlign::Right,
                        _ => TextAlign::Center,
                    },
                    shadow: self.shadow.unwrap_or(fallback.shadow),
                    max_width: self.max_width.unwrap_or(fallback.max_width),
                    font_family: self.font.clone().unwrap_or(fallback.font_family),
                    plate: None,
                    ..fallback
                };
                LayerKind::Text(title)
            }
            "shape" => {
                let fallback = ShapeStyle::default();
                let shape = ShapeStyle {
                    kind: match self.shape.as_deref() {
                        Some("circle") => ShapeKind::Circle,
                        Some("triangle") => ShapeKind::Triangle,
                        _ => ShapeKind::Square,
                    },
                    width: self.width.unwrap_or(fallback.width),
                    height: self.height.unwrap_or(fallback.height),
                    fill: match &self.fill {
                        Some(fill) => Some(parse_color(fill).ok_or_else(|| {
                            format!("layer `{}`: `{fill}` is not a colour", self.id)
                        })?),
                        None => fallback.fill,
                    },
                    corner_radius: self.corner.unwrap_or(fallback.corner_radius),
                    ..fallback
                };
                LayerKind::Shape(shape)
            }
            "icon" => {
                let file = self
                    .file
                    .clone()
                    .ok_or_else(|| format!("layer `{}`: an icon names its file", self.id))?;
                LayerKind::Icon {
                    file,
                    width: self.width.unwrap_or(0.1),
                    height: self.height.unwrap_or(0.1),
                }
            }
            other => {
                return Err(format!(
                    "layer `{}`: `{other}` is not text, shape or icon",
                    self.id
                ));
            }
        };
        let enter = parse_move(self.enter.as_deref(), &self.id, "enter")?;
        let exit = parse_move(self.exit.as_deref(), &self.id, "exit")?;
        let cycle = match self.cycle.as_deref() {
            None | Some("") => None,
            Some(name) => Some(
                Cycle::parse(name)
                    .ok_or_else(|| format!("layer `{}`: `{name}` is not a loop", self.id))?,
            ),
        };
        let unit = match self.unit.as_deref() {
            None | Some("block") => Unit::Block,
            Some("word") => Unit::Word,
            Some("glyph") => Unit::Glyph,
            Some(other) => {
                return Err(format!(
                    "layer `{}`: `{other}` is not block, word or glyph",
                    self.id
                ));
            }
        };
        Ok(Layer {
            id: self.id,
            x: self.x,
            y: self.y,
            kind,
            enter,
            exit,
            cycle,
            cycle_seconds: self.loop_seconds.max(0.05),
            unit,
            stagger: self.stagger.max(0.0),
        })
    }
}

fn parse_move(name: Option<&str>, layer: &str, which: &str) -> Result<Option<Move>, String> {
    match name {
        None | Some("") => Ok(None),
        Some(name) => Move::parse(name)
            .map(Some)
            .ok_or_else(|| format!("layer `{layer}`: `{name}` is not a {which} move")),
    }
}

fn font_name(source: &str) -> Option<String> {
    let file: File = toml::from_str(source).ok()?;
    file.font.filter(|name| !name.trim().is_empty())
}

fn inside(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(format!("`{name}` leaves the package folder"));
    }
    Ok(folder.join(path))
}

fn parse_color(text: &str) -> Option<Color> {
    let hex = text.trim().strip_prefix('#')?;
    let byte = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    match hex.len() {
        6 => Some(Color {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: 255,
        }),
        8 => Some(Color {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: byte(6)?,
        }),
        _ => None,
    }
}

fn frame_shares(from: f64, to: f64, length: f64, fps: f64) -> Vec<Share> {
    let fps = fps.max(1.0);
    let start = (from * fps).floor() as i64;
    let end = (to * fps).ceil() as i64;
    let mut out = Vec::new();
    for frame in start..end.max(start + 1) {
        let at = (frame as f64 / fps).clamp(from, (to - 1e-6).max(from));
        let next = ((frame + 1) as f64 / fps).min(to);
        if next - at.max(from) <= 1e-9 && frame + 1 < end {
            continue;
        }
        out.push(Share {
            from: (at.max(from) / length).clamp(0.0, 1.0),
            to: (next / length).clamp(0.0, 1.0),
            at,
        });
    }
    out
}

fn resolved(package: &MotionPackage, text: &MotionText) -> Vec<Layer> {
    let mut layers = package.layers.clone();
    for slot in &package.slots {
        let value = text
            .slots
            .iter()
            .find(|held| held.key == slot.key)
            .map(|held| held.value.clone())
            .unwrap_or_else(|| slot.default.clone());
        for layer in &mut layers {
            if !slot.layers.iter().any(|id| id == &layer.id) {
                continue;
            }
            match (&slot.kind, &value, &mut layer.kind) {
                (SlotKind::Text, MotionValue::Text(words), LayerKind::Text(title)) => {
                    title.content = words.clone();
                }
                (SlotKind::Color, MotionValue::Color(color), LayerKind::Text(title)) => {
                    title.color = *color;
                }
                (SlotKind::Color, MotionValue::Color(color), LayerKind::Shape(shape)) => {
                    shape.fill = Some(*color);
                }
                (SlotKind::Size, MotionValue::Size(size), LayerKind::Text(title)) => {
                    title.font_size *= size;
                }
                (SlotKind::Size, MotionValue::Size(size), LayerKind::Shape(shape)) => {
                    shape.width *= size;
                    if shape.height > 0.0 {
                        shape.height *= size;
                    }
                }
                (
                    SlotKind::Size,
                    MotionValue::Size(size),
                    LayerKind::Icon { width, height, .. },
                ) => {
                    *width *= size;
                    *height *= size;
                }
                _ => {}
            }
        }
    }
    layers
}

fn draw_layer(
    canvas: &mut Pixmap,
    fonts: &Fonts,
    package: &MotionPackage,
    layer: &Layer,
    width: u32,
    height: u32,
    time: f64,
    length: f64,
    enter: f64,
    exit: f64,
) -> Result<(), String> {
    let shift_x = layer.x * f64::from(width);
    let shift_y = layer.y * f64::from(height);
    match &layer.kind {
        LayerKind::Text(title) if layer.unit != Unit::Block && layer.stagger > 0.0 => {
            let style = title_style(title);
            let laid = concat_text::render_frame(fonts, &style, width, height)
                .map_err(|error| error.to_string())?;
            let units = units_of(layer.unit, title, &laid);
            for (index, unit) in units.iter().enumerate() {
                let pose = pose_at(layer, time, length, enter, exit, index, units.len());
                if pose.opacity <= 0.001 {
                    continue;
                }
                let isolated = isolate(&style, unit);
                let painted = concat_text::render_frame(fonts, &isolated, width, height)
                    .map_err(|error| error.to_string())?;
                blit(
                    canvas,
                    &painted.rgba,
                    painted.width,
                    painted.height,
                    pose,
                    unit.cx + shift_x,
                    unit.cy + shift_y,
                    shift_x,
                    shift_y,
                )?;
            }
        }
        LayerKind::Text(title) => {
            let pose = pose_at(layer, time, length, enter, exit, 0, 1);
            if pose.opacity <= 0.001 {
                return Ok(());
            }
            let painted = concat_text::render_frame(fonts, &title_style(title), width, height)
                .map_err(|error| error.to_string())?;
            let cx = f64::from(painted.width) / 2.0 + f64::from(painted.block_dx) + shift_x;
            let cy = f64::from(painted.height) / 2.0 + f64::from(painted.block_dy) + shift_y;
            blit(
                canvas,
                &painted.rgba,
                painted.width,
                painted.height,
                pose,
                cx,
                cy,
                shift_x,
                shift_y,
            )?;
        }
        LayerKind::Shape(shape) => {
            let pose = pose_at(layer, time, length, enter, exit, 0, 1);
            if pose.opacity <= 0.001 {
                return Ok(());
            }
            let painted =
                concat_text::render_shape_frame(&titles::shape_style_of(shape), width, height)
                    .map_err(|error| error.to_string())?;
            blit(
                canvas,
                &painted.rgba,
                painted.width,
                painted.height,
                pose,
                f64::from(width) / 2.0 + shift_x,
                f64::from(height) / 2.0 + shift_y,
                shift_x,
                shift_y,
            )?;
        }
        LayerKind::Icon {
            file,
            width: icon_w,
            height: icon_h,
        } => {
            let pose = pose_at(layer, time, length, enter, exit, 0, 1);
            if pose.opacity <= 0.001 {
                return Ok(());
            }
            let bytes = package
                .icons
                .get(file)
                .ok_or_else(|| format!("icon `{file}` is missing"))?;
            let icon = decode_png(bytes)?;
            let mut layer_canvas =
                Pixmap::new(width, height).ok_or_else(|| "icon canvas".to_owned())?;
            let dw = (*icon_w * f64::from(height)).max(1.0) as f32;
            let dh = (*icon_h * f64::from(height)).max(1.0) as f32;
            let dx = (f64::from(width) / 2.0 + shift_x - f64::from(dw) / 2.0) as f32;
            let dy = (f64::from(height) / 2.0 + shift_y - f64::from(dh) / 2.0) as f32;
            let sx = dw / icon.width() as f32;
            let sy = dh / icon.height() as f32;
            layer_canvas.draw_pixmap(
                0,
                0,
                icon.as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                },
                Transform::from_row(sx, 0.0, 0.0, sy, dx, dy),
                None,
            );
            blit(
                canvas,
                &straight(&layer_canvas),
                width,
                height,
                pose,
                f64::from(width) / 2.0 + shift_x,
                f64::from(height) / 2.0 + shift_y,
                0.0,
                0.0,
            )?;
        }
    }
    Ok(())
}

struct UnitBox {
    chars: (usize, usize),
    cx: f64,
    cy: f64,
}

fn units_of(unit: Unit, title: &Title, laid: &concat_text::RenderedFrame) -> Vec<UnitBox> {
    match unit {
        Unit::Block => vec![UnitBox {
            chars: (0, title.content.chars().count()),
            cx: f64::from(laid.width) / 2.0,
            cy: f64::from(laid.height) / 2.0,
        }],
        Unit::Glyph => {
            let mut out = Vec::new();
            let mut seen = Vec::new();
            for glyph in &laid.glyphs {
                if seen.contains(&glyph.cluster) {
                    continue;
                }
                seen.push(glyph.cluster);
                let start = char_index(&title.content, glyph.cluster);
                out.push(UnitBox {
                    chars: (start, start + 1),
                    cx: f64::from(glyph.x) + f64::from(glyph.width) / 2.0,
                    cy: f64::from(glyph.y) + f64::from(glyph.height) / 2.0,
                });
            }
            out
        }
        Unit::Word => laid
            .words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                let ranges = word_ranges(&title.content);
                let chars = ranges.get(index).copied().unwrap_or((0, 0));
                UnitBox {
                    chars,
                    cx: f64::from(word.x) + f64::from(word.width) / 2.0,
                    cy: f64::from(word.y) + f64::from(word.height) / 2.0,
                }
            })
            .collect(),
    }
}

fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (index, ch) in text.chars().enumerate() {
        if ch.is_whitespace() {
            if let Some(from) = start.take() {
                out.push((from, index));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(from) = start {
        out.push((from, text.chars().count()));
    }
    out
}

fn char_index(text: &str, byte: usize) -> usize {
    text.get(..byte.min(text.len()))
        .map(|head| head.chars().count())
        .unwrap_or(0)
}

fn isolate(style: &TitleStyle, unit: &UnitBox) -> TitleStyle {
    let count = style.content.chars().count();
    let mut runs = Vec::new();
    if unit.chars.0 > 0 {
        runs.push(TitleRun {
            start: 0,
            end: unit.chars.0,
            opacity: Some(0.0),
            ..TitleRun::default()
        });
    }
    if unit.chars.1 < count {
        runs.push(TitleRun {
            start: unit.chars.1,
            end: count,
            opacity: Some(0.0),
            ..TitleRun::default()
        });
    }
    TitleStyle {
        runs,
        ..style.clone()
    }
}

fn pose_at(
    layer: &Layer,
    time: f64,
    length: f64,
    enter: f64,
    exit: f64,
    index: usize,
    count: usize,
) -> Pose {
    let mut pose = Pose::REST;
    let delay = layer.stagger * index as f64;
    if let Some(kind) = layer.enter
        && enter > 0.0
    {
        let local = time - delay;
        let span = enter;
        if local < span {
            let s = if local <= 0.0 {
                -1.0
            } else {
                -1.0 + (local / span).clamp(0.0, 1.0)
            };
            pose = kind.pose(s);
        }
    }
    let exit_start = (length - exit).max(0.0);
    if let Some(kind) = layer.exit
        && exit > 0.0
        && time >= exit_start
    {
        let order = count.saturating_sub(1).saturating_sub(index);
        let local = time - exit_start - layer.stagger * order as f64;
        let s = if local <= 0.0 {
            0.0
        } else {
            (local / exit).clamp(0.0, 1.0)
        };
        pose = kind.pose(s);
    }
    if let Some(cycle) = layer.cycle {
        let lap = layer.cycle_seconds.max(0.05);
        pose = pose.then(cycle.pose(time / lap, 1.0));
    }
    pose
}

fn blit(
    canvas: &mut Pixmap,
    rgba: &[u8],
    width: u32,
    height: u32,
    pose: Pose,
    pivot_x: f64,
    pivot_y: f64,
    shift_x: f64,
    shift_y: f64,
) -> Result<(), String> {
    let Some(src) = Pixmap::from_vec(
        premul(rgba),
        tiny_skia::IntSize::from_wh(width, height).ok_or("size")?,
    ) else {
        return Err("a layer painted the wrong size".to_owned());
    };
    let mut transform = Transform::from_translate(shift_x as f32, shift_y as f32);
    let px = pivot_x as f32;
    let py = pivot_y as f32;
    transform = Transform::from_translate(px, py)
        .pre_concat(Transform::from_rotate(pose.rotation as f32))
        .pre_concat(Transform::from_scale(
            (pose.scale * pose.stretch_x) as f32,
            (pose.scale * pose.stretch_y) as f32,
        ))
        .pre_concat(Transform::from_translate(-px, -py))
        .pre_concat(transform)
        .pre_concat(Transform::from_translate(
            (pose.dx * f64::from(canvas.width())) as f32,
            (pose.dy * f64::from(canvas.height())) as f32,
        ));
    canvas.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &PixmapPaint {
            opacity: pose.opacity.clamp(0.0, 1.0) as f32,
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        },
        transform,
        None,
    );
    Ok(())
}

fn placeholder(
    canvas: &mut Pixmap,
    fonts: &Fonts,
    template: &str,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let title = Title {
        content: format!("Missing\n{template}"),
        font_size: 0.06,
        shadow: false,
        color: Color::rgb(220, 220, 220),
        ..Title::default()
    };
    let painted = concat_text::render_frame(fonts, &title_style(&title), width, height)
        .map_err(|e| e.to_string())?;
    blit(
        canvas,
        &painted.rgba,
        painted.width,
        painted.height,
        Pose::REST,
        f64::from(width) / 2.0,
        f64::from(height) / 2.0,
        0.0,
        0.0,
    )
}

fn title_style(style: &Title) -> TitleStyle {
    TitleStyle {
        content: style.content.clone(),
        font_family: style.font_family.clone(),
        font_size: style.font_size,
        font_weight: style.font_weight,
        italic: style.italic,
        underline: style.underline,
        strikethrough: style.strikethrough,
        color: titles::hex_of(style.color),
        align: match style.align {
            TextAlign::Left => Align::Left,
            TextAlign::Right => Align::Right,
            TextAlign::Center | TextAlign::Unknown(_) => Align::Center,
        },
        stroke_width: style.stroke_width,
        stroke_color: titles::hex_of(style.stroke_color),
        shadow: style.shadow,
        background: String::new(),
        background_radius: 0.0,
        background_padding_x: 0.0,
        background_padding_y: 0.0,
        line_height: style.line_height,
        tracking: style.tracking,
        max_width: style.max_width,
        max_height: style.max_height,
        runs: Vec::new(),
        finish: None,
    }
}

fn premul(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for pixel in rgba.chunks_exact(4) {
        let a = u16::from(pixel[3]);
        out.push(((u16::from(pixel[0]) * a) / 255) as u8);
        out.push(((u16::from(pixel[1]) * a) / 255) as u8);
        out.push(((u16::from(pixel[2]) * a) / 255) as u8);
        out.push(pixel[3]);
    }
    out
}

fn straight(canvas: &Pixmap) -> Vec<u8> {
    let mut out = Vec::with_capacity(canvas.data().len());
    for pixel in canvas.data().chunks_exact(4) {
        let a = pixel[3];
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            out.push(((u16::from(pixel[0]) * 255) / u16::from(a)) as u8);
            out.push(((u16::from(pixel[1]) * 255) / u16::from(a)) as u8);
            out.push(((u16::from(pixel[2]) * 255) / u16::from(a)) as u8);
            out.push(a);
        }
    }
    out
}

fn encode(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(rgba)
            .map_err(|error| error.to_string())?;
    }
    Ok(png)
}

fn decode_png(bytes: &[u8]) -> Result<Pixmap, String> {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|error| error.to_string())?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()]
            .chunks_exact(3)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        _ => return Err("the icon is not an RGB PNG".to_owned()),
    };
    Pixmap::from_vec(
        premul(&rgba),
        tiny_skia::IntSize::from_wh(info.width, info.height).ok_or("icon size")?,
    )
    .ok_or_else(|| "the icon did not decode".to_owned())
}

fn ink_box(rgba: &[u8], width: u32, height: u32) -> (u32, u32, i32, i32) {
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4 + 3) as usize;
            if rgba.get(at).copied().unwrap_or(0) > 8 {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    if right <= left || bottom <= top {
        return (0, 0, 0, 0);
    }
    let block_w = right - left;
    let block_h = bottom - top;
    let dx = ((left + right) as i32 - width as i32) / 2;
    let dy = ((top + bottom) as i32 - height as i32) / 2;
    (block_w, block_h, dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = r##"
format = 1
[template]
id = "studio.card"
name = "Card"
duration = 2
enter = 0.3
exit = 0.2
[[slot]]
key = "line"
kind = "text"
default = "Hi"
layer = "line"
[[layer]]
id = "line"
kind = "text"
text = "Hi"
enter = "pop"
"##;

    #[test]
    fn builtins_parse_and_a_bad_slot_is_refused() {
        assert_eq!(builtins().len(), 3);
        assert_eq!(builtins()[0].id, "concat.letter-pop");
        for package in builtins() {
            assert!(
                package.note.len() > 280,
                "{} note is too short to tell it from another template",
                package.id
            );
            assert!(!package.tags.is_empty(), "{} has no tags", package.id);
        }
        let package = MotionPackage::parse(OWN, false).expect("reads");
        assert_eq!(package.slots[0].key, "line");
        let bad = OWN.replace("layer = \"line\"", "layer = \"nope\"");
        let error = MotionPackage::parse(&bad, false).expect_err("slot");
        assert!(error.message.contains("nope"), "{error}");
    }

    #[test]
    fn a_path_that_leaves_the_folder_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("pack");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("template.toml"),
            r##"
format = 1
[template]
id = "studio.icon"
name = "Icon"
[[layer]]
id = "mark"
kind = "icon"
file = "../secret.png"
"##,
        )
        .unwrap();
        let error = MotionPackage::from_folder(&folder).expect_err("escape");
        assert!(error.message.contains("leaves"), "{error}");
    }

    #[test]
    fn a_template_paints_and_a_missing_one_keeps_a_placeholder() {
        let dirs = AppDirs::under(tempfile::tempdir().unwrap().path());
        let fonts = Fonts::new();
        let package = &builtins()[0];
        let text = instance(package);
        let start = paint(&fonts, &dirs, &text, 320, 180, 0.0, package.duration).expect("start");
        let hold = paint(&fonts, &dirs, &text, 320, 180, 1.2, package.duration).expect("hold");
        assert_eq!((start.width, start.height), (320, 180));
        assert!(hold.block_width > 0 && hold.block_height > 0);
        assert_ne!(start.rgba, hold.rgba, "the entrance is not the hold");
        let missing = MotionText {
            template: "nobody.gone".into(),
            version: 1,
            slots: Vec::new(),
        };
        let drawn = paint(&fonts, &dirs, &missing, 320, 180, 0.0, 2.0).expect("placeholder");
        assert!(drawn.block_width > 0);
    }

    #[test]
    fn a_search_reads_a_templates_name_note_tags_and_keywords() {
        let letter = builtins()
            .iter()
            .find(|package| package.id == "concat.letter-pop")
            .expect("letter pop");
        let lower = builtins()
            .iter()
            .find(|package| package.id == "concat.lower-third")
            .expect("lower third");
        for query in ["letter", "glyph", "0.045", "back-out glyph"] {
            assert!(found_by(letter, query), "{query} finds nothing");
            assert!(!found_by(lower, query), "{query} finds the lower third");
        }
        assert!(found_by(lower, "interview"));
        assert!(found_by(lower, "lower-third"));
        assert!(found_by(lower, "ease-out"));
        assert!(!found_by(lower, "interview glyph"), "every word counts");
        let icon = builtins()
            .iter()
            .find(|package| package.id == "concat.icon-title")
            .expect("icon title");
        assert!(found_by(icon, "zoom-out"));
        assert!(!found_by(letter, "zoom-out"));
        let plain = MotionPackage::parse(OWN, false).expect("reads");
        assert!(plain.note.is_empty() && plain.tags.is_empty());
        assert!(found_by(&plain, "card"));
        let spaced = OWN.replace(
            "name = \"Card\"",
            "name = \"Card\"\ntags = [\"lower third\"]",
        );
        let error = MotionPackage::parse(&spaced, false).expect_err("space");
        assert!(error.message.contains("one word"), "{error}");
    }

    #[test]
    fn a_short_clip_scales_enter_and_exit() {
        let package = MotionPackage::parse(OWN, false).unwrap();
        let (enter, exit) = spans(&package, 0.25);
        assert!((enter + exit - 0.25).abs() < 1e-9);
        let shares = shares(Some(&package), 2.0, 10.0);
        assert!(shares.len() > 3, "{shares:?}");
        assert!(shares.iter().any(|share| share.to - share.from > 0.2));
    }

    #[test]
    fn glyph_stagger_is_not_the_hold() {
        let dirs = AppDirs::under(tempfile::tempdir().unwrap().path());
        let fonts = Fonts::new();
        let package = builtins()
            .iter()
            .find(|package| package.id == "concat.letter-pop")
            .expect("letter pop");
        let text = instance(package);
        let early = paint(&fonts, &dirs, &text, 320, 180, 0.08, package.duration).expect("early");
        let later = paint(&fonts, &dirs, &text, 320, 180, 0.28, package.duration).expect("later");
        let hold = paint(&fonts, &dirs, &text, 320, 180, 1.2, package.duration).expect("hold");
        assert_ne!(early.rgba, later.rgba, "letters arrive one after another");
        assert_ne!(later.rgba, hold.rgba);
        let lower = builtins()
            .iter()
            .find(|package| package.id == "concat.lower-third")
            .expect("lower third");
        let mut edited = instance(lower);
        edited.set(
            "title".into(),
            concat_doc::model::MotionValue::Text("Ada".into()),
        );
        edited.set(
            "accent".into(),
            concat_doc::model::MotionValue::Color(concat_doc::model::Color {
                r: 61,
                g: 139,
                b: 253,
                a: 255,
            }),
        );
        let before = paint(
            &fonts,
            &dirs,
            &instance(lower),
            320,
            180,
            1.5,
            lower.duration,
        )
        .expect("before");
        let after = paint(&fonts, &dirs, &edited, 320, 180, 1.5, lower.duration).expect("after");
        assert_ne!(before.rgba, after.rgba, "slots change the hold");
        // The bar is wider than the words: the stage box has to cover both.
        assert!(
            before.block_width > 90 && before.block_width < 200,
            "lower third hold is {}px wide",
            before.block_width
        );
        let gone = paint(
            &fonts,
            &dirs,
            &instance(lower),
            320,
            180,
            lower.duration,
            lower.duration,
        )
        .expect("exit");
        assert!(
            gone.block_width < before.block_width,
            "the last frame of the exit is not the hold"
        );
    }
}
