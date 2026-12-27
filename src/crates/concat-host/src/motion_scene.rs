// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Apple Motion scenes: a `.motn` project (ozml) read and painted.
//!
//! A Motion template is a scene of layers, groups, shapes, images, text
//! and a camera, with keyframed parameters. This module reads that scene
//! and paints one moment of it. Preview and export both call [`paint`],
//! so a still and the file match. Published controls in the scene become
//! the slots a placed clip can change.
//!
//! The painter covers the nodes these templates are built from: colour
//! solids, rectangles, still images, text, groups, a camera, opacity and
//! transform curves, and the Zoom Blur and Bulge filters. A node it does
//! not know is left out and named in [`Scene::skipped`].

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use concat_text::{Align, Fonts, TitleStyle};
use tiny_skia::{
    BlendMode, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform,
};

/// Motion's usual time base: ticks in one second of scene time.
const FALLBACK_BASE: f64 = 153_600.0;

/// Default camera angle of view, in degrees. Motion's framing camera uses
/// this when the project does not say otherwise.
const DEFAULT_FOV: f64 = 45.0;

/// A scene read from a `.motn` file, ready to paint.
#[derive(Clone, Debug)]
pub struct Scene {
    /// The file it was read from.
    pub source: PathBuf,
    /// Scene width in pixels.
    pub width: u32,
    /// Scene height in pixels.
    pub height: u32,
    /// Length in seconds.
    pub duration: f64,
    /// Frames per second.
    pub fps: f64,
    /// The name a clip can take.
    pub name: String,
    /// Published controls, in the order the scene lists them.
    pub slots: Vec<Slot>,
    /// Node kinds this build does not paint.
    pub skipped: Vec<String>,
    root: Vec<Node>,
    camera: Option<Node>,
    media: HashMap<String, MediaClip>,
    folder: PathBuf,
}

/// One published control.
#[derive(Clone, Debug)]
pub struct Slot {
    /// Stable key: object id and published name.
    pub key: String,
    /// The name the scene published.
    pub name: String,
    /// What the control changes.
    pub kind: SlotKind,
    /// The value in the file.
    pub default: String,
    /// The scene object the control writes.
    pub object: String,
    /// The parameter path inside that object.
    pub channel: String,
}

/// What a published control holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// Words.
    Text,
    /// A colour, `#rrggbb`.
    Color,
    /// A still the person can replace.
    Image,
    /// A number the painter does not offer yet; kept so the list is complete.
    Other,
}

/// Values set on one placed scene, keyed by [`Slot::key`].
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    /// Text, colour or image path.
    pub values: HashMap<String, String>,
}

#[derive(Clone, Debug)]
struct MediaClip {
    relative: Option<String>,
    absolute: Option<String>,
    width: f64,
    height: f64,
}

#[derive(Clone, Debug)]
struct Node {
    id: String,
    name: String,
    /// The text style object, when this node is text. Face controls are
    /// published on that style, not on the text node.
    style_id: String,
    kind: Kind,
    start: f64,
    end: f64,
    offset: f64,
    children: Vec<Node>,
    params: Vec<Param>,
    filters: Vec<Filter>,
    text: String,
    font: String,
    font_size: f64,
    align: Align,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Group,
    Color,
    Shape,
    Image,
    Text,
    Camera,
    Other,
}

#[derive(Clone, Debug)]
struct Filter {
    name: String,
    start: f64,
    end: f64,
    offset: f64,
    params: Vec<Param>,
}

#[derive(Clone, Debug)]
struct Param {
    id: String,
    name: String,
    flags: u64,
    value: Option<f64>,
    text: Option<String>,
    curve: Option<Curve>,
    children: Vec<Param>,
}

/// Motion sets this bit on a channel folder that is switched off.
const DISABLED: u64 = 0x8000;

#[derive(Clone, Debug)]
struct Curve {
    keys: Vec<Key>,
}

#[derive(Clone, Debug)]
struct Key {
    time: f64,
    value: f64,
    interpolation: i32,
    in_t: f64,
    in_v: f64,
    out_t: f64,
    out_v: f64,
}

/// Read a `.motn` file, or a folder that holds one.
pub fn open(path: &Path) -> Result<Scene, String> {
    let file = motn_in(path)?;
    let xml = fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    parse(&xml, &file)
}

/// The `.motn` a path names: the file itself, or the one inside a folder.
pub fn motn_in(path: &Path) -> Result<PathBuf, String> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    if path.is_dir() {
        let mut found = Vec::new();
        let entries = fs::read_dir(path).map_err(|error| error.to_string())?;
        for entry in entries.flatten() {
            let child = entry.path();
            if child.extension().and_then(|ext| ext.to_str()) == Some("motn") {
                found.push(child);
            }
        }
        found.sort();
        if let Some(file) = found.into_iter().next() {
            return Ok(file);
        }
        return Err(format!("{} holds no .motn file", path.display()));
    }
    Err(format!("{} is not a Motion template", path.display()))
}

/// Whether a path is a Motion template file or a folder of one.
pub fn is_template(path: &Path) -> bool {
    if path.extension().and_then(|ext| ext.to_str()) == Some("motn") {
        return true;
    }
    path.is_dir() && motn_in(path).is_ok()
}

fn parse(xml: &str, file: &Path) -> Result<Scene, String> {
    // Motion writes a DOCTYPE. The parser refuses a DTD, and the scene
    // does not need one.
    let xml = strip_doctype(xml);
    let doc = roxmltree::Document::parse(&xml).map_err(|error| error.to_string())?;
    let root = doc.root_element();
    if root.tag_name().name() != "ozml" {
        return Err("this file is not an Apple Motion scene".to_owned());
    }
    let mut factories = HashMap::new();
    for factory in root.children().filter(|node| node.has_tag_name("factory")) {
        let id = factory.attribute("id").unwrap_or("").to_owned();
        let kind = factory
            .children()
            .find(|node| node.has_tag_name("description"))
            .and_then(|node| node.text())
            .unwrap_or("")
            .to_owned();
        factories.insert(id, kind);
    }
    let scene = root
        .children()
        .find(|node| node.has_tag_name("scene"))
        .ok_or_else(|| "the Motion file has no scene".to_owned())?;
    let settings = scene
        .children()
        .find(|node| node.has_tag_name("sceneSettings"));
    let width = child_u32(settings, "width").unwrap_or(1920);
    let height = child_u32(settings, "height").unwrap_or(1080);
    let fps = child_f64(settings, "frameRate").unwrap_or(30.0).max(1.0);
    let frames = child_f64(settings, "duration").unwrap_or(fps);
    let duration = (frames / fps).max(1.0 / fps);

    let folder = file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut skipped = Vec::new();
    let mut roots = Vec::new();
    let mut camera = None;
    let mut media = HashMap::new();
    for child in scene.children().filter(|node| node.is_element()) {
        match child.tag_name().name() {
            "footage" => read_footage(child, &mut media),
            "layer" | "group" | "scenenode" => {
                let node = read_node(child, &factories, &mut skipped);
                if node.kind == Kind::Camera {
                    camera = Some(node);
                } else if node.kind != Kind::Other || !node.children.is_empty() {
                    roots.push(node);
                }
            }
            _ => {}
        }
    }

    let mut slots = Vec::new();
    if let Some(publish) = scene
        .children()
        .find(|node| node.has_tag_name("publishSettings"))
    {
        for target in publish
            .children()
            .filter(|node| node.has_tag_name("target"))
        {
            let object = target.attribute("object").unwrap_or("").to_owned();
            let channel = target.attribute("channel").unwrap_or("").to_owned();
            let name = target.attribute("name").unwrap_or("").to_owned();
            if object.is_empty() || name.is_empty() {
                continue;
            }
            let kind = slot_kind(&name, &channel, &roots);
            let default = slot_default(&roots, &object, &channel, kind);
            let label = match find_node(&roots, &object) {
                Some(node)
                    if matches!(kind, SlotKind::Text | SlotKind::Color)
                        && !node.name.is_empty() =>
                {
                    format!("{} · {name}", node.name)
                }
                _ => name.clone(),
            };
            slots.push(Slot {
                key: format!("{object}:{name}"),
                name: label,
                kind,
                default,
                object,
                channel,
            });
        }
    }

    let name = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Motion")
        .to_owned();
    Ok(Scene {
        source: file.to_path_buf(),
        width,
        height,
        duration,
        fps,
        name,
        slots,
        skipped,
        root: roots,
        camera,
        media,
        folder,
    })
}

fn strip_doctype(xml: &str) -> String {
    let Some(start) = xml.find("<!DOCTYPE") else {
        return xml.to_owned();
    };
    let Some(end) = xml[start..].find('>') else {
        return xml.to_owned();
    };
    let mut out = String::with_capacity(xml.len());
    out.push_str(&xml[..start]);
    out.push_str(&xml[start + end + 1..]);
    out
}

fn slot_kind(name: &str, channel: &str, roots: &[Node]) -> SlotKind {
    let lower = name.to_ascii_lowercase();
    if lower == "text" || channel.ends_with("/369") {
        SlotKind::Text
    } else if lower == "color" || lower == "colour" || lower == "fill" || lower == "face" {
        SlotKind::Color
    } else if lower.contains("drop zone") || channel.ends_with("/324/300") {
        SlotKind::Image
    } else {
        let _ = roots;
        SlotKind::Other
    }
}

fn slot_default(roots: &[Node], object: &str, channel: &str, kind: SlotKind) -> String {
    let Some(node) = find_node(roots, object) else {
        return String::new();
    };
    match kind {
        SlotKind::Text => node.text.clone(),
        SlotKind::Color => {
            let color = color_of(node).unwrap_or([1.0, 1.0, 1.0, 1.0]);
            hex(color)
        }
        SlotKind::Image => channel_text(node, channel).unwrap_or_default(),
        SlotKind::Other => String::new(),
    }
}

fn find_node<'a>(nodes: &'a [Node], id: &str) -> Option<&'a Node> {
    for node in nodes {
        if node.id == id || (!node.style_id.is_empty() && node.style_id == id) {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn read_footage(node: roxmltree::Node<'_, '_>, media: &mut HashMap<String, MediaClip>) {
    for clip in node.children().filter(|child| child.has_tag_name("clip")) {
        let id = clip.attribute("id").unwrap_or("").to_owned();
        if id.is_empty() {
            continue;
        }
        let relative = child_text(clip, "relativeURL");
        let absolute = child_text(clip, "pathURL");
        let width = named_f64(clip, "Fixed Width").unwrap_or(1920.0);
        let height = named_f64(clip, "Fixed Height").unwrap_or(1080.0);
        media.insert(
            id,
            MediaClip {
                relative,
                absolute,
                width,
                height,
            },
        );
    }
}

fn read_node(
    node: roxmltree::Node<'_, '_>,
    factories: &HashMap<String, String>,
    skipped: &mut Vec<String>,
) -> Node {
    let factory = node
        .attribute("factoryID")
        .and_then(|id| factories.get(id))
        .map(String::as_str)
        .unwrap_or("");
    let kind = match node.tag_name().name() {
        "layer" | "group" => Kind::Group,
        "scenenode" => match factory {
            "Generator" => Kind::Color,
            "Shape" => Kind::Shape,
            "Image" => Kind::Image,
            "Text" => Kind::Text,
            "Camera" => Kind::Camera,
            "Project" | "Widget" => Kind::Group,
            other => {
                if !other.is_empty() {
                    skipped.push(format!(
                        "{} ({other})",
                        node.attribute("name").unwrap_or("node")
                    ));
                }
                Kind::Other
            }
        },
        _ => Kind::Other,
    };
    let (start, end, offset) = timing(node);
    let mut children = Vec::new();
    let mut filters = Vec::new();
    for child in node.children().filter(|child| child.is_element()) {
        match child.tag_name().name() {
            "layer" | "group" | "scenenode" => {
                children.push(read_node(child, factories, skipped));
            }
            "filter" => {
                let (start, end, offset) = timing(child);
                filters.push(Filter {
                    name: child
                        .attribute("pluginName")
                        .or_else(|| child.attribute("name"))
                        .unwrap_or("")
                        .to_owned(),
                    start,
                    end,
                    offset,
                    params: child_params(child),
                });
            }
            _ => {}
        }
    }
    let params = child_params(node);
    let text = node
        .descendants()
        .find(|child| child.has_tag_name("text"))
        .and_then(|child| child.text())
        .unwrap_or("")
        .trim_end()
        .to_owned();
    let font = node
        .descendants()
        .find(|child| child.has_tag_name("font"))
        .and_then(|child| child.text())
        .unwrap_or("Helvetica")
        .to_owned();
    let font_size = named_param(&params, "Size")
        .and_then(|param| param.value)
        .unwrap_or(48.0);
    let align = match named_param(&params, "Alignment").and_then(|param| param.value) {
        Some(value) if value < 0.5 => Align::Left,
        Some(value) if value > 1.5 => Align::Right,
        _ => Align::Center,
    };
    let style_id = node
        .children()
        .find(|child| child.has_tag_name("style"))
        .and_then(|child| child.attribute("id"))
        .unwrap_or("")
        .to_owned();
    Node {
        id: node.attribute("id").unwrap_or("").to_owned(),
        name: node.attribute("name").unwrap_or("").to_owned(),
        style_id,
        kind,
        start,
        end,
        offset,
        children,
        params,
        filters,
        text,
        font,
        font_size,
        align,
    }
}

fn child_params(node: roxmltree::Node<'_, '_>) -> Vec<Param> {
    node.children()
        .filter(|child| child.has_tag_name("parameter") || child.has_tag_name("style"))
        .map(read_param)
        .collect()
}

fn read_param(node: roxmltree::Node<'_, '_>) -> Param {
    let curve = node
        .children()
        .find(|child| child.has_tag_name("curve"))
        .map(read_curve);
    let text = node
        .children()
        .find(|child| child.has_tag_name("text") || child.has_tag_name("font"))
        .and_then(|child| child.text())
        .map(str::to_owned);
    let value = node
        .attribute("value")
        .and_then(|value| value.parse().ok())
        .or_else(|| {
            node.children()
                .find(|child| child.has_tag_name("curve"))
                .and_then(|curve| curve.attribute("value"))
                .and_then(|value| value.parse().ok())
        });
    let children = node
        .children()
        .filter(|child| child.has_tag_name("parameter"))
        .map(read_param)
        .collect();
    Param {
        id: node.attribute("id").unwrap_or("").to_owned(),
        name: node.attribute("name").unwrap_or("").to_owned(),
        flags: node
            .attribute("flags")
            .and_then(|flags| flags.parse().ok())
            .unwrap_or(0),
        value,
        text,
        curve,
        children,
    }
}

fn read_curve(node: roxmltree::Node<'_, '_>) -> Curve {
    let mut keys = Vec::new();
    for key in node
        .children()
        .filter(|child| child.has_tag_name("keypoint"))
    {
        let time = key
            .children()
            .find(|child| child.has_tag_name("time"))
            .and_then(|child| child.text())
            .map(parse_time)
            .unwrap_or(0.0);
        let value = key
            .children()
            .find(|child| child.has_tag_name("value"))
            .and_then(|child| child.text())
            .and_then(|text| text.parse().ok())
            .unwrap_or(0.0);
        let interpolation = key
            .attribute("interpolation")
            .and_then(|value| value.parse().ok())
            .unwrap_or(1);
        keys.push(Key {
            time,
            value,
            interpolation,
            in_t: child_named_f64(key, "inputTangentTime").unwrap_or(0.0),
            in_v: child_named_f64(key, "inputTangentValue").unwrap_or(0.0),
            out_t: child_named_f64(key, "outputTangentTime").unwrap_or(0.0),
            out_v: child_named_f64(key, "outputTangentValue").unwrap_or(0.0),
        });
    }
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    Curve { keys }
}

fn timing(node: roxmltree::Node<'_, '_>) -> (f64, f64, f64) {
    let Some(timing) = node.children().find(|child| child.has_tag_name("timing")) else {
        return (0.0, f64::INFINITY, 0.0);
    };
    let start = timing.attribute("in").map(parse_time).unwrap_or(0.0);
    let end = timing
        .attribute("out")
        .map(parse_time)
        .unwrap_or(f64::INFINITY);
    let offset = timing.attribute("offset").map(parse_time).unwrap_or(0.0);
    (start, end, offset)
}

fn parse_time(text: &str) -> f64 {
    let mut parts = text.split_whitespace();
    let ticks: f64 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .unwrap_or(0.0);
    let base: f64 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .unwrap_or(FALLBACK_BASE);
    if base == 0.0 { 0.0 } else { ticks / base }
}

fn child_text(node: roxmltree::Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .map(str::to_owned)
}

fn child_u32(node: Option<roxmltree::Node<'_, '_>>, tag: &str) -> Option<u32> {
    child_f64(node, tag).map(|value| value.round() as u32)
}

fn child_f64(node: Option<roxmltree::Node<'_, '_>>, tag: &str) -> Option<f64> {
    let node = node?;
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .and_then(|text| text.parse().ok())
}

fn child_named_f64(node: roxmltree::Node<'_, '_>, tag: &str) -> Option<f64> {
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .and_then(|text| text.parse().ok())
}

fn named_f64(node: roxmltree::Node<'_, '_>, name: &str) -> Option<f64> {
    node.descendants()
        .find(|child| child.has_tag_name("parameter") && child.attribute("name") == Some(name))
        .and_then(|child| child.attribute("value"))
        .and_then(|value| value.parse().ok())
}

fn named_param<'a>(params: &'a [Param], name: &str) -> Option<&'a Param> {
    for param in params {
        if param.name == name {
            return Some(param);
        }
        if let Some(found) = named_param(&param.children, name) {
            return Some(found);
        }
    }
    None
}

fn channel_text(node: &Node, channel: &str) -> Option<String> {
    let param = param_at(&node.params, channel)?;
    param
        .text
        .clone()
        .or_else(|| param.value.map(|value| value.to_string()))
}

fn param_at<'a>(params: &'a [Param], channel: &str) -> Option<&'a Param> {
    let mut current = params;
    let mut found = None;
    for id in channel
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        let next = current.iter().find(|param| param.id == id)?;
        found = Some(next);
        current = &next.children;
    }
    found
}

/// Evaluate a named parameter at the node's local time.
fn value_at(node: &Node, name: &str, local: f64, fallback: f64) -> f64 {
    named_param(&node.params, name)
        .map(|param| eval(param, local, fallback))
        .unwrap_or(fallback)
}

fn eval(param: &Param, local: f64, fallback: f64) -> f64 {
    if let Some(curve) = &param.curve {
        return curve_at(curve, local).unwrap_or(fallback);
    }
    param.value.unwrap_or(fallback)
}

fn curve_at(curve: &Curve, time: f64) -> Option<f64> {
    let keys = &curve.keys;
    if keys.is_empty() {
        return None;
    }
    if time <= keys[0].time {
        return Some(keys[0].value);
    }
    if time >= keys[keys.len() - 1].time {
        return Some(keys[keys.len() - 1].value);
    }
    let index = keys
        .windows(2)
        .position(|pair| time >= pair[0].time && time <= pair[1].time)?;
    let a = &keys[index];
    let b = &keys[index + 1];
    if a.interpolation == 0 {
        return Some(a.value);
    }
    let span = (b.time - a.time).max(1e-9);
    let linear = (time - a.time) / span;
    if a.out_t.abs() < 1e-9 && b.in_t.abs() < 1e-9 {
        return Some(a.value + (b.value - a.value) * linear);
    }
    Some(bezier(a, b, time))
}

fn bezier(a: &Key, b: &Key, time: f64) -> f64 {
    let x0 = a.time;
    let x1 = a.time + a.out_t;
    let x2 = b.time + b.in_t;
    let x3 = b.time;
    let y0 = a.value;
    let y1 = a.value + a.out_v;
    let y2 = b.value + b.in_v;
    let y3 = b.value;
    let mut low = 0.0;
    let mut high = 1.0;
    let mut u = (time - a.time) / (b.time - a.time).max(1e-9);
    for _ in 0..18 {
        let x = cubic(x0, x1, x2, x3, u);
        if x < time {
            low = u;
        } else {
            high = u;
        }
        u = (low + high) * 0.5;
    }
    cubic(y0, y1, y2, y3, u)
}

fn cubic(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
}

/// One painted frame.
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

/// Paint `scene` at `time` seconds onto a `width` by `height` canvas.
pub fn paint(
    fonts: &Fonts,
    scene: &Scene,
    overrides: &Overrides,
    width: u32,
    height: u32,
    time: f64,
) -> Result<Painted, String> {
    let width = width.max(1);
    let height = height.max(1);
    let mut canvas =
        Pixmap::new(width, height).ok_or_else(|| "the frame is too large to paint".to_owned())?;
    let camera = camera_at(scene, time);
    let scale_x = f64::from(width) / f64::from(scene.width.max(1));
    let scale_y = f64::from(height) / f64::from(scene.height.max(1));
    let view = View {
        camera,
        scale_x,
        scale_y,
        width,
        height,
        scene_height: scene.height,
        time,
    };
    // Motion lists the front layer first. Paint back to front.
    for node in scene.root.iter().rev() {
        paint_node(
            fonts,
            scene,
            overrides,
            node,
            &view,
            Affine::identity(),
            1.0,
            &mut canvas,
        )?;
    }
    let mut rgba = straight(&canvas);
    let (block_width, block_height, block_dx, block_dy) = ink_box(&rgba, width, height);
    // The canvas is premultiplied inside tiny-skia; the caller wants straight bytes.
    let _ = &mut rgba;
    let png = encode(&straight(&canvas), width, height)?;
    Ok(Painted {
        png,
        rgba: straight(&canvas),
        width,
        height,
        block_width,
        block_height,
        block_dx,
        block_dy,
    })
}

struct View {
    camera: Camera,
    scale_x: f64,
    scale_y: f64,
    width: u32,
    height: u32,
    scene_height: u32,
    time: f64,
}

#[derive(Clone, Copy)]
struct Camera {
    x: f64,
    y: f64,
    z: f64,
    distance: f64,
}

fn camera_at(scene: &Scene, time: f64) -> Camera {
    let distance = (f64::from(scene.height) * 0.5) / (DEFAULT_FOV.to_radians() * 0.5).tan();
    let Some(camera) = &scene.camera else {
        return Camera {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            distance,
        };
    };
    let local = time - camera.offset;
    Camera {
        x: axis(camera, "Position", "X", local, 0.0),
        y: axis(camera, "Position", "Y", local, 0.0),
        z: axis(camera, "Position", "Z", local, 0.0),
        distance,
    }
}

fn axis(node: &Node, group: &str, axis: &str, local: f64, fallback: f64) -> f64 {
    let Some(group) = named_param(&node.params, group) else {
        return fallback;
    };
    group
        .children
        .iter()
        .find(|param| param.name == axis)
        .map(|param| eval(param, local, fallback))
        .unwrap_or(fallback)
}

#[derive(Clone, Copy)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Affine {
    fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    fn mul(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            tx: self.a * other.tx + self.c * other.ty + self.tx,
            ty: self.b * other.tx + self.d * other.ty + self.ty,
        }
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.tx,
            self.b * x + self.d * y + self.ty,
        )
    }
}

fn local_xform(node: &Node, local: f64) -> Affine {
    let px = axis(node, "Position", "X", local, 0.0);
    let py = axis(node, "Position", "Y", local, 0.0);
    let sx = axis(node, "Scale", "X", local, 1.0);
    let sy = axis(node, "Scale", "Y", local, 1.0);
    let rz = axis(node, "Rotation", "Z", local, 0.0);
    let rx = axis(node, "Rotation", "X", local, 0.0);
    let ax = axis(node, "Anchor Point", "X", local, 0.0);
    let ay = axis(node, "Anchor Point", "Y", local, 0.0);
    // A turn about X foreshortens the height. Past a quarter turn the
    // face is the back, which reads as a vertical flip.
    let flip = rx.cos();
    let (sin, cos) = rz.sin_cos();
    let sy = sy * flip;
    // T(position) * R * S * T(-anchor)
    let a = cos * sx;
    let b = sin * sx;
    let c = -sin * sy;
    let d = cos * sy;
    Affine {
        a,
        b,
        c,
        d,
        tx: px - (a * ax + c * ay),
        ty: py - (b * ax + d * ay),
    }
}

fn visible(node: &Node, time: f64) -> bool {
    time + 1e-4 >= node.start && time <= node.end + 1e-3
}

fn paint_node(
    fonts: &Fonts,
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    parent: Affine,
    parent_opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    if !visible(node, view.time) {
        return Ok(());
    }
    let local = view.time - node.offset;
    let opacity = parent_opacity * value_at(node, "Opacity", local, 1.0).clamp(0.0, 1.0);
    if opacity <= 0.001 {
        return Ok(());
    }
    let world = parent.mul(local_xform(node, local));
    if node.kind == Kind::Group || !node.children.is_empty() {
        for child in node.children.iter().rev() {
            paint_node(fonts, scene, overrides, child, view, world, opacity, canvas)?;
        }
    }
    let filtered = node
        .filters
        .iter()
        .any(|filter| visible_filter(filter, view.time));
    if filtered {
        let mut layer = Pixmap::new(view.width, view.height)
            .ok_or_else(|| "the frame is too large to paint".to_owned())?;
        paint_leaf(fonts, scene, overrides, node, view, world, 1.0, &mut layer)?;
        apply_filters(node, view, &mut layer);
        let paint = PixmapPaint {
            opacity: opacity as f32,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        canvas.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), None);
    } else {
        paint_leaf(fonts, scene, overrides, node, view, world, opacity, canvas)?;
    }
    Ok(())
}

fn visible_filter(filter: &Filter, time: f64) -> bool {
    time + 1e-4 >= filter.start && time <= filter.end + 1e-3
}

fn paint_leaf(
    fonts: &Fonts,
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    world: Affine,
    opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    match node.kind {
        Kind::Color => fill_solid(scene, overrides, node, view, opacity, canvas),
        Kind::Shape => fill_shape(scene, overrides, node, view, world, opacity, canvas),
        Kind::Image => draw_image(scene, overrides, node, view, world, opacity, canvas),
        Kind::Text => draw_text(fonts, scene, overrides, node, view, world, opacity, canvas),
        Kind::Group | Kind::Camera | Kind::Other => Ok(()),
    }
}

fn fill_solid(
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    let color = override_color(scene, overrides, node)
        .unwrap_or_else(|| color_of(node).unwrap_or([0.0, 0.0, 0.0, 1.0]));
    let mut paint = Paint::default();
    paint.set_color_rgba8(
        channel(color[0]),
        channel(color[1]),
        channel(color[2]),
        channel(color[3] * opacity),
    );
    if let Some(rect) = Rect::from_xywh(0.0, 0.0, view.width as f32, view.height as f32) {
        canvas.fill_rect(rect, &paint, Transform::identity(), None);
    }
    Ok(())
}

fn fill_shape(
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    world: Affine,
    opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    let local = view.time - node.offset;
    let (width, height) = shape_size(node);
    if width <= 0.0 || height <= 0.0 {
        return Ok(());
    }
    let fill_on = named_param(&node.params, "Fill").is_none_or(|fill| fill.flags & DISABLED == 0);
    let outline =
        named_param(&node.params, "Outline").filter(|outline| outline.flags & DISABLED == 0);
    let fill = if fill_on {
        override_color(scene, overrides, node).or_else(|| fill_color(node))
    } else {
        None
    };
    if fill.is_none() && outline.is_none() {
        return Ok(());
    }
    let mut path = PathBuilder::new();
    let hw = (width * 0.5) as f32;
    let hh = (height * 0.5) as f32;
    path.move_to(-hw, -hh);
    path.line_to(hw, -hh);
    path.line_to(hw, hh);
    path.line_to(-hw, hh);
    path.close();
    let Some(path) = path.finish() else {
        return Ok(());
    };
    let transform = to_screen(world, view);
    if let Some(color) = fill {
        let mut paint = Paint::default();
        paint.set_color_rgba8(
            channel(color[0]),
            channel(color[1]),
            channel(color[2]),
            channel(color[3] * opacity),
        );
        paint.anti_alias = true;
        canvas.fill_path(&path, &paint, tiny_skia::FillRule::Winding, transform, None);
    }
    if let Some(outline) = outline {
        let last = named_param(&outline.children, "Last Point Offset")
            .map(|param| eval(param, local, 1.0))
            .unwrap_or(1.0);
        if last > 0.02 {
            let brush = named_param(&outline.children, "Brush Color");
            let color = brush
                .map(|brush| {
                    [
                        channel_value(brush, "Red").unwrap_or(1.0),
                        channel_value(brush, "Green").unwrap_or(1.0),
                        channel_value(brush, "Blue").unwrap_or(1.0),
                        1.0,
                    ]
                })
                .unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let width = named_param(&outline.children, "Width")
                .and_then(|param| param.value)
                .unwrap_or(8.0);
            let mut paint = Paint::default();
            paint.set_color_rgba8(
                channel(color[0]),
                channel(color[1]),
                channel(color[2]),
                channel(color[3] * opacity * last.clamp(0.0, 1.0)),
            );
            paint.anti_alias = true;
            let stroke = tiny_skia::Stroke {
                width: width as f32,
                ..tiny_skia::Stroke::default()
            };
            canvas.stroke_path(&path, &paint, &stroke, transform, None);
        }
    }
    Ok(())
}

fn shape_size(node: &Node) -> (f64, f64) {
    let width = named_param(&node.params, "Width")
        .and_then(|param| param.value)
        .or_else(|| {
            named_param(&node.params, "Radius").and_then(|radius| {
                radius
                    .children
                    .iter()
                    .find(|param| param.name == "X")
                    .and_then(|param| param.value)
            })
        })
        .unwrap_or(0.0);
    let height = named_param(&node.params, "Height")
        .and_then(|param| param.value)
        .or_else(|| {
            named_param(&node.params, "Radius").and_then(|radius| {
                radius
                    .children
                    .iter()
                    .find(|param| param.name == "Y")
                    .and_then(|param| param.value)
            })
        })
        .unwrap_or(0.0);
    (width, height)
}

fn draw_image(
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    world: Affine,
    opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    let local = view.time - node.offset;
    let source = value_at(node, "Source Media", local, 0.0).round() as i64;
    let media = scene.media.get(&source.to_string());
    let placed_w = named_param(&node.params, "Width")
        .and_then(|param| param.value)
        .or_else(|| media.map(|clip| clip.width))
        .unwrap_or(100.0);
    let placed_h = named_param(&node.params, "Height")
        .and_then(|param| param.value)
        .or_else(|| media.map(|clip| clip.height))
        .unwrap_or(100.0);
    let pixmap = override_image(scene, overrides, node)
        .or_else(|| media.and_then(|clip| load_media(scene, clip)))
        .unwrap_or_else(|| placeholder(placed_w, placed_h));
    let sx = placed_w / f64::from(pixmap.width().max(1));
    let sy = placed_h / f64::from(pixmap.height().max(1));
    let fitted = world.mul(Affine {
        a: sx,
        b: 0.0,
        c: 0.0,
        d: sy,
        tx: 0.0,
        ty: 0.0,
    });
    // Pixmap origin is top-left; Motion centres the image on the node.
    let centred = fitted.mul(Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: -f64::from(pixmap.width()) * 0.5,
        ty: -f64::from(pixmap.height()) * 0.5,
    });
    // Image Y grows down, Motion Y grows up: flip in the pixmap's own space
    // before the world transform... the screen transform already flips Y,
    // and the pixmap is Y-down, so shift and flip the pixmap.
    let flipped = centred.mul(Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: -1.0,
        tx: 0.0,
        ty: f64::from(pixmap.height()),
    });
    let paint = PixmapPaint {
        opacity: opacity as f32,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    canvas.draw_pixmap(
        0,
        0,
        pixmap.as_ref().as_ref(),
        &paint,
        to_screen(flipped, view),
        None,
    );
    Ok(())
}

fn draw_text(
    fonts: &Fonts,
    scene: &Scene,
    overrides: &Overrides,
    node: &Node,
    view: &View,
    world: Affine,
    opacity: f64,
    canvas: &mut Pixmap,
) -> Result<(), String> {
    let words = override_text(scene, overrides, node).unwrap_or_else(|| node.text.clone());
    if words.trim().is_empty() {
        return Ok(());
    }
    let color = override_color(scene, overrides, node)
        .or_else(|| text_color(node))
        .unwrap_or([1.0, 1.0, 1.0, 1.0]);
    let italic = node.font.to_ascii_lowercase().contains("italic");
    let family = node
        .font
        .trim_end_matches("-Italic")
        .trim_end_matches("-italic")
        .to_owned();
    let style = TitleStyle {
        content: words,
        font_family: family,
        font_size: (node.font_size / f64::from(view.scene_height.max(1))).max(0.005),
        font_weight: if node.font.to_ascii_lowercase().contains("bold") {
            700.0
        } else {
            500.0
        },
        italic,
        underline: false,
        strikethrough: false,
        color: hex(color),
        align: node.align,
        stroke_width: 0.0,
        stroke_color: "#000000".to_owned(),
        shadow: false,
        background: String::new(),
        background_radius: 0.0,
        background_padding_x: 0.0,
        background_padding_y: 0.0,
        line_height: 1.05,
        tracking: 0.0,
        max_width: 0.0,
        max_height: 0.0,
        runs: Vec::new(),
        finish: None,
    };
    let rendered = concat_text::render_frame(fonts, &style, view.width, view.height)
        .map_err(|error| error.to_string())?;
    let pixmap = pixmap_from_rgba(&rendered.rgba, rendered.width, rendered.height)?;
    // Motion places a text object by its baseline. The title renderer
    // centres the line on the canvas, so the baseline is put on the
    // node's projected position instead of the canvas centre.
    let (cx, cy) = project(world.apply(0.0, 0.0), view);
    let origin_x = f64::from(view.width) * 0.5;
    let origin_y = baseline_of(&rendered).unwrap_or(f64::from(view.height) * 0.5);
    let local = view.time - node.offset;
    let rz = axis(node, "Rotation", "Z", local, 0.0);
    let sx = axis(node, "Scale", "X", local, 1.0) * view.camera_scale();
    let sy = axis(node, "Scale", "Y", local, 1.0)
        * axis(node, "Rotation", "X", local, 0.0).cos()
        * view.camera_scale();
    let (sin, cos) = rz.sin_cos();
    // Screen transform: translate to projected centre, rotate, scale, then
    // from canvas centre. Parent rotation is not fully carried; group
    // rotation is rare in these templates and position still follows.
    let transform = Transform::from_row(
        (cos * sx) as f32,
        (sin * sx) as f32,
        (-sin * sy) as f32,
        (cos * sy) as f32,
        (cx - (cos * sx) * origin_x + (sin * sy) * origin_y) as f32,
        (cy - (sin * sx) * origin_x - (cos * sy) * origin_y) as f32,
    );
    let paint = PixmapPaint {
        opacity: opacity as f32,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    canvas.draw_pixmap(0, 0, pixmap.as_ref(), &paint, transform, None);
    Ok(())
}

/// The baseline of a single rendered line, in canvas pixels, y down.
/// Most glyphs sit on it; a descender ends lower, so the median bottom
/// is the baseline rather than the lowest ink.
fn baseline_of(rendered: &concat_text::RenderedFrame) -> Option<f64> {
    let mut bottoms: Vec<i32> = rendered
        .glyphs
        .iter()
        .filter(|glyph| glyph.height > 0)
        .map(|glyph| glyph.y + glyph.height as i32)
        .collect();
    if bottoms.is_empty() {
        return None;
    }
    bottoms.sort_unstable();
    Some(f64::from(bottoms[bottoms.len() / 2]))
}

impl View {
    fn camera_scale(&self) -> f64 {
        let depth = self.camera.distance + self.camera.z;
        if depth.abs() < 1.0 {
            1.0
        } else {
            self.camera.distance / depth
        }
    }
}

fn project(point: (f64, f64), view: &View) -> (f64, f64) {
    let scale = view.camera_scale();
    let x = (point.0 - view.camera.x) * scale;
    let y = (point.1 - view.camera.y) * scale;
    (
        f64::from(view.width) * 0.5 + x * view.scale_x,
        f64::from(view.height) * 0.5 - y * view.scale_y,
    )
}

fn to_screen(world: Affine, view: &View) -> Transform {
    // Motion space (Y up, origin centre) to pixels (Y down).
    let scale = view.camera_scale();
    let mapped = Affine {
        a: world.a * scale * view.scale_x,
        b: -world.b * scale * view.scale_y,
        c: world.c * scale * view.scale_x,
        d: -world.d * scale * view.scale_y,
        tx: f64::from(view.width) * 0.5 + (world.tx - view.camera.x) * scale * view.scale_x,
        ty: f64::from(view.height) * 0.5 - (world.ty - view.camera.y) * scale * view.scale_y,
    };
    Transform::from_row(
        mapped.a as f32,
        mapped.b as f32,
        mapped.c as f32,
        mapped.d as f32,
        mapped.tx as f32,
        mapped.ty as f32,
    )
}

fn apply_filters(node: &Node, view: &View, layer: &mut Pixmap) {
    for filter in &node.filters {
        if !visible_filter(filter, view.time) {
            continue;
        }
        let local = view.time - filter.offset;
        match filter.name.as_str() {
            "Zoom Blur" => {
                let amount = named_param(&filter.params, "Amount")
                    .map(|param| eval(param, local, 0.0))
                    .unwrap_or(0.0);
                zoom_blur(layer, amount);
            }
            "Bulge" => bulge(layer, 0.35),
            _ => {}
        }
    }
}

fn zoom_blur(layer: &mut Pixmap, amount: f64) {
    if amount < 1.0 {
        return;
    }
    let width = layer.width() as i32;
    let height = layer.height() as i32;
    let source = layer.clone();
    let cx = f64::from(width) * 0.5;
    let cy = f64::from(height) * 0.5;
    let steps = 8;
    let reach = (amount / 1000.0).clamp(0.0, 1.0) * 0.35;
    let pixels = layer.pixels_mut();
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 4];
            for step in 0..steps {
                let t = f64::from(step) / f64::from(steps - 1);
                let sx = cx + (f64::from(x) - cx) * (1.0 - reach * t);
                let sy = cy + (f64::from(y) - cy) * (1.0 - reach * t);
                let px = sample(&source, sx, sy);
                for c in 0..4 {
                    sum[c] += u32::from(px[c]);
                }
            }
            let at = (y * width + x) as usize;
            pixels[at] = tiny_skia::PremultipliedColorU8::from_rgba(
                (sum[0] / steps) as u8,
                (sum[1] / steps) as u8,
                (sum[2] / steps) as u8,
                (sum[3] / steps) as u8,
            )
            .unwrap_or(pixels[at]);
        }
    }
}

fn bulge(layer: &mut Pixmap, strength: f64) {
    let width = layer.width() as i32;
    let height = layer.height() as i32;
    let source = layer.clone();
    let cx = f64::from(width) * 0.5;
    let cy = f64::from(height) * 0.5;
    let radius = f64::from(width.min(height)) * 0.45;
    let pixels = layer.pixels_mut();
    for y in 0..height {
        for x in 0..width {
            let dx = f64::from(x) - cx;
            let dy = f64::from(y) - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let (sx, sy) = if dist < radius && dist > 0.0 {
                let norm = dist / radius;
                let pull = 1.0 - strength * (1.0 - norm) * (1.0 - norm);
                (cx + dx * pull, cy + dy * pull)
            } else {
                (f64::from(x), f64::from(y))
            };
            let px = sample(&source, sx, sy);
            let at = (y * width + x) as usize;
            if let Some(color) =
                tiny_skia::PremultipliedColorU8::from_rgba(px[0], px[1], px[2], px[3])
            {
                pixels[at] = color;
            }
        }
    }
}

fn sample(pixmap: &Pixmap, x: f64, y: f64) -> [u8; 4] {
    let x = x.round() as i32;
    let y = y.round() as i32;
    if x < 0 || y < 0 || x >= pixmap.width() as i32 || y >= pixmap.height() as i32 {
        return [0, 0, 0, 0];
    }
    let pixel = pixmap.pixels()[(y as usize) * pixmap.width() as usize + x as usize];
    [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
}

fn color_of(node: &Node) -> Option<[f64; 4]> {
    fill_color(node).or_else(|| {
        let red = named_param(&node.params, "Red")?.value?;
        let green = named_param(&node.params, "Green")?.value?;
        let blue = named_param(&node.params, "Blue")?.value?;
        Some([red, green, blue, 1.0])
    })
}

fn fill_color(node: &Node) -> Option<[f64; 4]> {
    // A shape keeps its fill under Object/Fill/Fill Color, and a colour
    // solid under Object/Color Solid/Color. The channels sit a level or
    // two down, and a channel left at its default may have no value.
    let fill =
        named_param(&node.params, "Fill Color").or_else(|| named_param(&node.params, "Color"))?;
    // Motion writes black as 0 and leaves a white channel unwritten.
    Some([
        channel_value(fill, "Red").unwrap_or(1.0),
        channel_value(fill, "Green").unwrap_or(1.0),
        channel_value(fill, "Blue").unwrap_or(1.0),
        1.0,
    ])
}

fn channel_value(param: &Param, name: &str) -> Option<f64> {
    named_param(&param.children, name).and_then(|channel| channel.value)
}

fn text_color(node: &Node) -> Option<[f64; 4]> {
    color_of(node)
}

fn owns(node: &Node, object: &str) -> bool {
    node.id == object || (!node.style_id.is_empty() && node.style_id == object)
}

fn override_text(scene: &Scene, overrides: &Overrides, node: &Node) -> Option<String> {
    scene.slots.iter().find_map(|slot| {
        if slot.kind == SlotKind::Text && owns(node, &slot.object) {
            overrides.values.get(&slot.key).cloned()
        } else {
            None
        }
    })
}

fn override_color(scene: &Scene, overrides: &Overrides, node: &Node) -> Option<[f64; 4]> {
    scene.slots.iter().find_map(|slot| {
        if slot.kind == SlotKind::Color && owns(node, &slot.object) {
            overrides
                .values
                .get(&slot.key)
                .and_then(|value| parse_hex(value))
        } else {
            None
        }
    })
}

fn override_image(scene: &Scene, overrides: &Overrides, node: &Node) -> Option<Arc<Pixmap>> {
    let path = scene.slots.iter().find_map(|slot| {
        if slot.kind == SlotKind::Image && owns(node, &slot.object) {
            overrides
                .values
                .get(&slot.key)
                .filter(|value| Path::new(value).is_file())
                .cloned()
        } else {
            None
        }
    })?;
    load_path(Path::new(&path))
}

fn load_media(scene: &Scene, clip: &MediaClip) -> Option<Arc<Pixmap>> {
    if let Some(relative) = &clip.relative {
        let decoded = percent_decode(relative);
        let path = scene.folder.join(&decoded);
        if let Some(pixmap) = load_path(&path) {
            return Some(pixmap);
        }
        if let Some(name) = Path::new(&decoded).file_name() {
            let beside = scene.folder.join("Media").join(name);
            if let Some(pixmap) = load_path(&beside) {
                return Some(pixmap);
            }
        }
    }
    if let Some(absolute) = &clip.absolute {
        let trimmed = absolute.strip_prefix("file://").unwrap_or(absolute);
        let decoded = percent_decode(trimmed);
        if let Some(pixmap) = load_path(Path::new(&decoded)) {
            return Some(pixmap);
        }
        // The author's absolute path is gone; look beside the scene.
        if let Some(name) = Path::new(&decoded).file_name() {
            let beside = scene.folder.join("Media").join(name);
            if let Some(pixmap) = load_path(&beside) {
                return Some(pixmap);
            }
        }
    }
    None
}

fn load_path(path: &Path) -> Option<Arc<Pixmap>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Pixmap>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(path)
    {
        return Some(found.clone());
    }
    let image = image::open(path).ok()?.to_rgba8();
    let pixmap = pixmap_from_rgba(image.as_raw(), image.width(), image.height()).ok()?;
    let pixmap = Arc::new(pixmap);
    cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(path.to_path_buf(), pixmap.clone());
    Some(pixmap)
}

fn placeholder(width: f64, height: f64) -> Arc<Pixmap> {
    let width = width.round().clamp(2.0, 2048.0) as u32;
    let height = height.round().clamp(2.0, 2048.0) as u32;
    let mut pixmap = Pixmap::new(width, height).unwrap_or_else(|| Pixmap::new(2, 2).expect("tiny"));
    pixmap.fill(tiny_skia::Color::from_rgba8(210, 210, 214, 255));
    Arc::new(pixmap)
}

fn pixmap_from_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Pixmap, String> {
    let mut pixmap = Pixmap::new(width, height).ok_or_else(|| "picture is too large".to_owned())?;
    let pixels = pixmap.pixels_mut();
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let at = index * 4;
        if at + 3 >= rgba.len() {
            break;
        }
        let alpha = rgba[at + 3];
        let premul = |channel: u8| ((u16::from(channel) * u16::from(alpha)) / 255) as u8;
        *pixel = tiny_skia::PremultipliedColorU8::from_rgba(
            premul(rgba[at]),
            premul(rgba[at + 1]),
            premul(rgba[at + 2]),
            alpha,
        )
        .unwrap_or(*pixel);
    }
    Ok(pixmap)
}

fn straight(canvas: &Pixmap) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(canvas.pixels().len() * 4);
    for pixel in canvas.pixels() {
        let alpha = pixel.alpha();
        if alpha == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let undo = |channel: u8| ((u16::from(channel) * 255) / u16::from(alpha)) as u8;
            rgba.extend_from_slice(&[
                undo(pixel.red()),
                undo(pixel.green()),
                undo(pixel.blue()),
                alpha,
            ]);
        }
    }
    rgba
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
    let dx = (left + right) as i32 / 2 - width as i32 / 2;
    let dy = (top + bottom) as i32 / 2 - height as i32 / 2;
    (block_w, block_h, dx, dy)
}

fn channel(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn hex(color: [f64; 4]) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(color[0]),
        channel(color[1]),
        channel(color[2])
    )
}

fn parse_hex(text: &str) -> Option<[f64; 4]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() < 6 {
        return None;
    }
    let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([
        f64::from(red) / 255.0,
        f64::from(green) / 255.0,
        f64::from(blue) / 255.0,
        1.0,
    ])
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &text[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One share of a clip: one painted frame.
pub fn frame_shares(length: f64, fps: f64) -> Vec<crate::motion_texts::Share> {
    let fps = fps.max(1.0);
    let length = length.max(1.0 / fps);
    let end = (length * fps).ceil() as i64;
    let mut out = Vec::new();
    for frame in 0..end.max(1) {
        let at = (frame as f64 / fps).min((length - 1e-6).max(0.0));
        let next = ((frame + 1) as f64 / fps).min(length);
        out.push(crate::motion_texts::Share {
            from: (at / length).clamp(0.0, 1.0),
            to: (next / length).clamp(0.0, 1.0),
            at,
        });
    }
    out
}

/// Copy a template into `into` and return the copied `.motn`.
///
/// The scene file and a `Media` folder beside it come along, so the
/// pictures the scene names stay with the project.
pub fn install(source: &Path, into: &Path) -> Result<PathBuf, String> {
    let file = motn_in(source)?;
    let folder = file.parent().unwrap_or(source);
    let name = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("motion");
    let dest = into.join(name);
    fs::create_dir_all(&dest).map_err(|error| error.to_string())?;
    let copied = dest.join(file.file_name().unwrap_or_default());
    fs::copy(&file, &copied).map_err(|error| error.to_string())?;
    let media = folder.join("Media");
    if media.is_dir() {
        copy_dir(&media, &dest.join("Media"))?;
    }
    Ok(copied)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|error| error.to_string())?;
    for entry in fs::read_dir(from).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Scenes already read, keyed by path and modification time.
pub fn cached(path: &Path) -> Result<Arc<Scene>, String> {
    type Held = (Option<std::time::SystemTime>, Arc<Scene>);
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Held>>> = OnceLock::new();
    let file = motn_in(path)?;
    let stamp = fs::metadata(&file).and_then(|meta| meta.modified()).ok();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut held = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((when, scene)) = held.get(&file)
        && *when == stamp
    {
        return Ok(scene.clone());
    }
    let scene = Arc::new(open(&file)?);
    held.insert(file, (stamp, scene.clone()));
    Ok(scene)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE ozxmlscene>
<ozml version="5.11">
<factory id="10" uuid="615c4bf6406511d88802000a95af90f2"><description>Generator</description></factory>
<factory id="14" uuid="712462a4323911d78f8400039389b702"><description>Shape</description></factory>
<factory id="19" uuid="babfc7777f4711d7aaa7000393833f6a"><description>Text</description></factory>
<scene>
  <sceneSettings>
    <width>640</width>
    <height>360</height>
    <duration>30</duration>
    <frameRate>30</frameRate>
  </sceneSettings>
  <publishSettings>
    <target object="3" channel="./2/369" name="Text"/>
  </publishSettings>
  <layer name="Front" id="1">
    <scenenode name="Title" id="3" factoryID="19">
      <timing in="0 153600 1 0" out="153600 153600 1 0" offset="0 153600 1 0"/>
      <style name="Style" id="4">
        <parameter name="Font" id="83"><font>Helvetica</font></parameter>
        <parameter name="Size" id="3" value="48"/>
        <parameter name="Face" id="14">
          <parameter name="Color" id="1">
            <parameter name="Red" id="1" value="1"/>
            <parameter name="Green" id="2" value="1"/>
            <parameter name="Blue" id="3" value="1"/>
          </parameter>
        </parameter>
      </style>
      <parameter name="Object" id="2">
        <parameter name="Text" id="369"><text>Hello</text></parameter>
      </parameter>
      <parameter name="Properties" id="1">
        <parameter name="Blending" id="200">
          <parameter name="Opacity" id="202" value="1"/>
        </parameter>
      </parameter>
    </scenenode>
    <scenenode name="Bar" id="2" factoryID="14">
      <timing in="0 153600 1 0" out="153600 153600 1 0" offset="0 153600 1 0"/>
      <parameter name="Object" id="2">
        <parameter name="Shape Type" id="1" value="5"/>
        <parameter name="Width" id="2" value="200"/>
        <parameter name="Height" id="3" value="40"/>
        <parameter name="Fill" id="4">
          <parameter name="Fill Color" id="1">
            <parameter name="Red" id="1" value="1"/>
            <parameter name="Green" id="2" value="0.2"/>
            <parameter name="Blue" id="3" value="0.1"/>
          </parameter>
        </parameter>
      </parameter>
    </scenenode>
    <timing in="0 153600 1 0" out="153600 153600 1 0" offset="0 153600 1 0"/>
  </layer>
  <layer name="Back" id="5">
    <scenenode name="Color Solid" id="6" factoryID="10">
      <timing in="0 153600 1 0" out="153600 153600 1 0" offset="0 153600 1 0"/>
      <parameter name="Object" id="2">
        <parameter name="Color Solid" id="1">
          <parameter name="Color" id="1">
            <parameter name="Red" id="1" value="0.1"/>
            <parameter name="Green" id="2" value="0.1"/>
            <parameter name="Blue" id="3" value="0.12"/>
          </parameter>
        </parameter>
      </parameter>
    </scenenode>
    <timing in="0 153600 1 0" out="153600 153600 1 0" offset="0 153600 1 0"/>
  </layer>
</scene>
</ozml>
"#;

    #[test]
    fn reads_a_small_scene_and_paints_it() {
        let dir = tempfile::tempdir().expect("temp");
        let file = dir.path().join("Sample.motn");
        fs::write(&file, SAMPLE).expect("write");
        let scene = open(&file).expect("parse");
        assert_eq!(scene.width, 640);
        assert_eq!(scene.height, 360);
        assert!((scene.duration - 1.0).abs() < 1e-6);
        assert_eq!(scene.slots.len(), 1);
        assert_eq!(scene.slots[0].kind, SlotKind::Text);
        assert_eq!(scene.slots[0].name, "Title · Text");
        assert_eq!(scene.slots[0].default, "Hello");
        let fonts = Fonts::bundled();
        let painted = paint(&fonts, &scene, &Overrides::default(), 640, 360, 0.2).expect("paint");
        assert_eq!(painted.rgba.len(), 640 * 360 * 4);
        let ink = painted.rgba.chunks(4).filter(|pixel| pixel[3] > 8).count();
        assert!(ink > 1000, "the scene should cover the frame, ink {ink}");

        let mut overrides = Overrides::default();
        overrides
            .values
            .insert(scene.slots[0].key.clone(), "Goodbye".to_owned());
        let changed = paint(&fonts, &scene, &overrides, 640, 360, 0.2).expect("override");
        assert_ne!(
            painted.rgba, changed.rgba,
            "a text slot should change the frame"
        );
    }

    #[test]
    fn copies_a_template_and_its_media_folder() {
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("pack");
        fs::create_dir_all(source.join("Media")).expect("media");
        fs::write(source.join("Title.motn"), SAMPLE).expect("motn");
        fs::write(source.join("Media").join("still.png"), b"png").expect("still");
        let into = dir.path().join("project").join("motion");
        let copied = install(&source, &into).expect("install");
        assert!(copied.ends_with("Title.motn"));
        assert!(into.join("Title").join("Media").join("still.png").is_file());
        assert!(is_template(&source));
    }
}
