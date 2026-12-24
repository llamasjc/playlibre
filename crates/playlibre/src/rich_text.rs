//! The reference platform's rich text: the tags a text object reads when its RichText is on
//! (`<b>`, `<i>`, `<u>`, `<s>`, `<font color size transparency>`, `<br/>`,
//! `<uc>`, `<sc>`, `<mark>`, `<stroke>`, comments) and the escapes `&lt;`
//! `&gt;` `&amp;` `&quot;` `&apos;`, turned into an egui layout.

use bevy_egui::egui;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Stroke};

/// The look a run of text has, from the tags around it.
#[derive(Clone, Copy)]
struct Style {
    colour: Color32,
    size: f32,
    italics: bool,
    underline: bool,
    strike: bool,
    upper: bool,
    small_caps: bool,
    face: Face,
    mark: Option<Color32>,
    stroke: Option<TagStroke>,
}

/// The outline a `<stroke>` tag gives its text.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TagStroke {
    pub colour: Color32,
    pub width: f32,
    /// The width is a share of the text's size.
    pub scaled: bool,
    pub square: bool,
}

/// Splits `job`'s sections so that the letters after the first `most` have
/// their own, and gives back the first of those.
pub fn split_after(job: &mut LayoutJob, strokes: &mut Vec<Option<TagStroke>>, most: usize) -> usize {
    let Some((at, _)) = job.text.char_indices().nth(most) else { return usize::MAX };
    let at = egui::text::ByteIndex(at);
    let Some(i) = job.sections.iter().position(|s| s.byte_range.end > at) else { return usize::MAX };
    if job.sections[i].byte_range.start >= at {
        return i;
    }
    let mut rest = job.sections[i].clone();
    job.sections[i].byte_range.end = at;
    rest.byte_range.start = at;
    rest.leading_space = 0.0;
    job.sections.insert(i + 1, rest);
    strokes.insert(i + 1, strokes[i]);
    i + 1
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum Weight {
    Light,
    #[default]
    Regular,
    Semibold,
    Bold,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Face {
    pub weight: Weight,
    pub mono: bool,
    pub italic: bool,
}

impl Face {
    pub fn weighing(n: u32, mono: bool, italic: bool) -> Face {
        let weight = match n {
            0..=349 => Weight::Light,
            350..=549 => Weight::Regular,
            550..=649 => Weight::Semibold,
            _ => Weight::Bold,
        };
        Face { weight, mono, italic }
    }

    fn bolder(self) -> Face {
        Face { weight: Weight::Bold, ..self }
    }
}

thread_local! {
    static FACES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_faces(on: bool) {
    FACES.set(on);
}

pub fn faces() -> bool {
    FACES.get()
}

thread_local! {
    static DETAIL: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// How many times its own size the canvas being drawn is drawn at.
pub fn detail() -> f32 {
    DETAIL.get()
}

/// Sets [`detail`] for the canvas about to be drawn.
pub fn set_detail(detail: f32) {
    DETAIL.set(detail);
}

/// Breaks `job` (laid out with no wrapping) into the lines the same text has
/// in `like`, whatever size either is.
pub fn keep_lines(job: &mut LayoutJob, like: &egui::Galley) {
    let mut chars = job.text.char_indices();
    let mut breaks = Vec::new();
    for (i, row) in like.rows.iter().enumerate() {
        let last = row.row.glyphs.len().checked_sub(1).and_then(|n| chars.nth(n));
        if row.ends_with_newline {
            chars.next();
        } else if i + 1 < like.rows.len()
            && let Some((at, c)) = last
        {
            breaks.push((at, c));
        }
    }
    // From the end, so the places before stay where they are.
    for (at, c) in breaks.into_iter().rev() {
        if c == ' ' {
            // The space the line broke at turns into the break.
            job.text.replace_range(at..at + 1, "\n");
            continue;
        }
        let after = at + c.len_utf8();
        job.text.insert(after, '\n');
        for section in &mut job.sections {
            let range = &mut section.byte_range;
            if range.start.0 >= after {
                range.start.0 += 1;
            }
            if range.end.0 >= after {
                range.end.0 += 1;
            }
        }
    }
}

/// The font for text whose lines are `size` points tall (TextSize is the
/// height of a line), rounded to whole points: every size used keeps
/// its own letters in the font texture, and once that fills up all text is
/// drawn again from scratch, which blanks the screen for a frame. On a
/// canvas drawn bigger or smaller than it is (see [`set_detail`]), whole
/// points of the canvas's own, so its text wraps the same at any size.
pub fn face_font(size: f32, face: Face) -> FontId {
    let detail = DETAIL.get();
    let size = (size / 1.2 / detail).round().max(1.0) * detail;
    if face.mono {
        return FontId::monospace(size);
    }
    if !FACES.get() {
        return FontId::proportional(size);
    }
    match face.weight {
        Weight::Regular => FontId::proportional(size),
        Weight::Light => crate::theme::light(size),
        Weight::Semibold => crate::theme::display(size),
        Weight::Bold => crate::theme::display_bold(size),
    }
}

pub fn plain_job(text: &str, size: f32, face: Face, colour: Color32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple(text.to_owned(), face_font(size, face), colour, width);
    for s in &mut job.sections {
        s.format.italics = face.italic;
        s.format.line_height = Some(size);
    }
    job
}

/// Text laid out with its tags read: `text` at `size` in `colour`, wrapped
/// at `width`; `scale` is how many screen points a GUI pixel is (for sizes
/// the tags give).
pub fn job(text: &str, size: f32, face: Face, colour: Color32, width: f32, scale: f32) -> LayoutJob {
    job_and_strokes(text, size, face, colour, width, scale).0
}

/// [`job`], and the outline of each of its sections.
pub fn job_and_strokes(
    text: &str,
    size: f32,
    face: Face,
    colour: Color32,
    width: f32,
    scale: f32,
) -> (LayoutJob, Vec<Option<TagStroke>>) {
    let mut strokes = Vec::new();
    let mut job = LayoutJob {
        wrap: egui::text::TextWrapping { max_width: width, ..Default::default() },
        ..Default::default()
    };
    let base = Style {
        colour,
        size,
        italics: face.italic,
        underline: false,
        strike: false,
        upper: false,
        small_caps: false,
        face,
        mark: None,
        stroke: None,
    };
    let mut stack: Vec<(String, Style)> = Vec::new();
    let mut style = base;
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        if rest.starts_with('<')
            && let Some(end) = rest.find('>')
            && let Some(tag) = parse_tag(&rest[1..end])
        {
            rest = &rest[end + 1..];
            match tag {
                Tag::Close(name) => {
                    if let Some(at) = stack.iter().rposition(|(n, _)| *n == name) {
                        style = stack[at].1;
                        stack.truncate(at);
                    }
                }
                Tag::Break => {
                    push(&mut job, &mut strokes, "\n", style);
                }
                Tag::Open(name, attrs) => {
                    stack.push((name.clone(), style));
                    apply(&mut style, &name, &attrs, base, scale);
                    if attrs.iter().any(|(k, _)| k == "/") {
                        style = stack.pop().map_or(style, |(_, s)| s);
                    }
                }
            }
            continue;
        }
        // Plain text up to the next tag.
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let next = rest[first..].find('<').map_or(rest.len(), |i| i + first);
        push(&mut job, &mut strokes, &unescape(&rest[..next]), style);
        rest = &rest[next..];
    }
    (job, strokes)
}

/// `text` without its tags.
pub fn plain(text: &str) -> String {
    job(text, 14.0, Face::default(), Color32::WHITE, f32::INFINITY, 1.0).text
}

enum Tag {
    Open(String, Vec<(String, String)>),
    Close(String),
    Break,
}

fn parse_tag(inner: &str) -> Option<Tag> {
    let inner = inner.trim();
    if let Some(name) = inner.strip_prefix('/') {
        let name = name.trim().to_ascii_lowercase();
        return known(&name).then_some(Tag::Close(name));
    }
    let self_closing = inner.ends_with('/');
    let inner = inner.trim_end_matches('/').trim();
    let (name, mut attr_text) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
    let name = name.to_ascii_lowercase();
    if name == "br" {
        return Some(Tag::Break);
    }
    if !known(&name) {
        return None;
    }
    let mut attrs = Vec::new();
    loop {
        attr_text = attr_text.trim_start();
        let Some(eq) = attr_text.find('=') else { break };
        let key = attr_text[..eq].trim().to_ascii_lowercase();
        let value_text = attr_text[eq + 1..].trim_start();
        let (value, left) = match value_text.chars().next() {
            Some(q @ ('"' | '\'')) => match value_text[1..].find(q) {
                Some(end) => (&value_text[1..1 + end], &value_text[end + 2..]),
                None => (&value_text[1..], ""),
            },
            _ => {
                let end = value_text.find(char::is_whitespace).unwrap_or(value_text.len());
                (&value_text[..end], &value_text[end..])
            }
        };
        attrs.push((key, value.to_owned()));
        attr_text = left;
    }
    if self_closing {
        attrs.push(("/".to_owned(), String::new()));
    }
    Some(Tag::Open(name, attrs))
}

fn known(name: &str) -> bool {
    matches!(
        name,
        "b" | "i" | "u" | "s" | "font" | "stroke" | "uc" | "uppercase" | "sc" | "smallcaps" | "mark"
    )
}

fn apply(style: &mut Style, name: &str, attrs: &[(String, String)], base: Style, scale: f32) {
    match name {
        "b" => style.face = style.face.bolder(),
        "i" => style.italics = true,
        "u" => style.underline = true,
        "s" => style.strike = true,
        "uc" | "uppercase" => style.upper = true,
        "sc" | "smallcaps" => style.small_caps = true,
        "stroke" => {
            let find = |names: &[&str]| {
                attrs.iter().find(|(k, _)| names.contains(&k.as_str())).map(|(_, v)| v.trim())
            };
            let number = |names: &[&str]| find(names).and_then(|v| v.parse::<f32>().ok());
            let clear = number(&["transparency", "tr"]).unwrap_or(0.0).clamp(0.0, 1.0);
            let c = find(&["color"]).and_then(self::colour).unwrap_or(Color32::BLACK);
            let alpha = ((1.0 - clear) * 255.0).round() as u8;
            style.stroke = Some(TagStroke {
                colour: Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha),
                width: number(&["thickness", "th"]).unwrap_or(1.0).max(0.0),
                scaled: find(&["sizing"]) == Some("scaled"),
                square: find(&["joins"]) == Some("miter"),
            });
        }
        "mark" => {
            let alpha = attrs
                .iter()
                .find(|(k, _)| k == "transparency")
                .and_then(|(_, v)| v.trim().parse::<f32>().ok())
                .map_or(255, |t| ((1.0 - t.clamp(0.0, 1.0)) * 255.0) as u8);
            let c = attrs.iter().find(|(k, _)| k == "color").and_then(|(_, v)| colour(v));
            style.mark = c.map(|c| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha));
        }
        "font" => {
            for (key, value) in attrs {
                match key.as_str() {
                    "color" => {
                        if let Some(c) = colour(value) {
                            style.colour =
                                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), style.colour.a());
                        }
                    }
                    "size" => {
                        if let Ok(n) = value.trim().parse::<f32>() {
                            // Sizes are in the same units as TextSize, scaled like it.
                            style.size = (n * scale).max(1.0);
                        }
                    }
                    "weight" => {
                        let v = value.trim().to_ascii_lowercase();
                        let n = match v.as_str() {
                            "thin" => Some(100),
                            "extralight" => Some(200),
                            "light" => Some(300),
                            "regular" => Some(400),
                            "medium" => Some(500),
                            "semibold" => Some(600),
                            "bold" => Some(700),
                            "extrabold" => Some(800),
                            "heavy" => Some(900),
                            _ => v.parse::<u32>().ok(),
                        };
                        if let Some(n) = n {
                            style.face = Face::weighing(n, style.face.mono, style.face.italic);
                        }
                    }
                    "face" | "family" => {
                        let v = value.to_ascii_lowercase();
                        style.face.mono = v.contains("mono") || v.contains("code");
                    }
                    "transparency" => {
                        if let Ok(t) = value.trim().parse::<f32>() {
                            let a = (f32::from(base.colour.a()) * (1.0 - t.clamp(0.0, 1.0))) as u8;
                            let c = style.colour;
                            style.colour = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// A colour written `#rrggbb`, `#rgb` or `rgb(r, g, b)`.
fn colour(text: &str) -> Option<Color32> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#').filter(|h| h.is_ascii()) {
        let n = |s: &str| u8::from_str_radix(s, 16).ok();
        return match hex.len() {
            6 => Some(Color32::from_rgb(n(&hex[0..2])?, n(&hex[2..4])?, n(&hex[4..6])?)),
            3 => {
                let d = |i: usize| n(&hex[i..=i]).map(|v| v * 17);
                Some(Color32::from_rgb(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        };
    }
    let inner = text.strip_prefix("rgb(")?.strip_suffix(')')?;
    let parts: Vec<u8> = inner
        .split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 255.0) as u8)
        .collect();
    (parts.len() == 3).then(|| Color32::from_rgb(parts[0], parts[1], parts[2]))
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn push(job: &mut LayoutJob, strokes: &mut Vec<Option<TagStroke>>, text: &str, style: Style) {
    // (Text added after some of the same look joins its section, whatever its outline.)
    let mut own = LayoutJob::default();
    write(&mut own, text, style);
    let start = job.text.len();
    job.text.push_str(&own.text);
    for mut s in own.sections {
        s.byte_range = egui::text::ByteIndex(s.byte_range.start.0 + start)
            ..egui::text::ByteIndex(s.byte_range.end.0 + start);
        match job.sections.last_mut() {
            Some(last) if last.format == s.format && strokes.last() == Some(&style.stroke) => {
                last.byte_range.end = s.byte_range.end;
            }
            _ => {
                job.sections.push(s);
                strokes.push(style.stroke);
            }
        }
    }
}

fn write(job: &mut LayoutJob, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    let mut format = TextFormat {
        font_id: face_font(style.size, style.face),
        color: style.colour,
        italics: style.italics,
        line_height: Some(style.size),
        ..Default::default()
    };
    if style.underline {
        format.underline = Stroke::new((style.size / 14.0).max(1.0), style.colour);
    }
    if style.strike {
        format.strikethrough = Stroke::new((style.size / 14.0).max(1.0), style.colour);
    }
    if let Some(mark) = style.mark {
        format.background = mark;
    }
    if style.face.weight == Weight::Bold && (style.face.mono || !FACES.get()) {
        format.font_id = FontId::new(
            (format.font_id.size / DETAIL.get() * 1.04).ceil() * DETAIL.get(),
            format.font_id.family.clone(),
        );
    }
    if style.small_caps {
        // Lower-case letters as smaller capitals.
        let mut run = String::new();
        let mut lower = None;
        for ch in text.chars() {
            let is_lower = ch.is_lowercase();
            if lower.is_some_and(|l| l != is_lower) {
                small_caps_run(job, &run, lower == Some(true), &format, style.size);
                run.clear();
            }
            lower = Some(is_lower);
            run.push(ch);
        }
        small_caps_run(job, &run, lower == Some(true), &format, style.size);
        return;
    }
    let text = if style.upper { text.to_uppercase() } else { text.to_owned() };
    job.append(&text, 0.0, format);
}

fn small_caps_run(job: &mut LayoutJob, run: &str, lower: bool, format: &TextFormat, size: f32) {
    if run.is_empty() {
        return;
    }
    let mut format = format.clone();
    if lower {
        format.font_id = FontId::new(
            (size * 0.8 / 1.2 / DETAIL.get()).round().max(1.0) * DETAIL.get(),
            format.font_id.family.clone(),
        );
    }
    job.append(&run.to_uppercase(), 0.0, format);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_tags_outline_their_text() {
        let text = "won <stroke color=\"#00A2FF\" th=\"2\" transparency=\"0.5\" joins=\"miter\">25</stroke>!";
        let (j, strokes) = job_and_strokes(text, 14.0, Face::default(), Color32::WHITE, f32::INFINITY, 1.0);
        assert_eq!((j.text.as_str(), j.sections.len()), ("won 25!", 3));
        let s = strokes[1].unwrap();
        assert_eq!((s.width, s.scaled, s.square, s.colour.a()), (2.0, false, true, 128));
        assert!(strokes[0].is_none() && strokes[2].is_none());
    }

    #[test]
    fn tags_go_and_their_looks_stay() {
        let j = job("<s>Done</s> next &lt;3", 14.0, Face::default(), Color32::WHITE, f32::INFINITY, 1.0);
        assert_eq!(j.text, "Done next <3");
        assert!(j.sections[0].format.strikethrough.width > 0.0);
        assert_eq!(j.sections[1].format.strikethrough.width, 0.0);
        let j = job(
            "a<br/>b <font color=\"#ff0000\" size=\"20\">red</font><uc>x</uc>",
            14.0,
            Face::default(),
            Color32::WHITE,
            f32::INFINITY,
            1.0,
        );
        assert_eq!(j.text, "a\nb redX");
        let red = j.sections.iter().find(|s| s.format.color == Color32::from_rgb(255, 0, 0)).unwrap();
        assert_eq!(red.format.line_height, Some(20.0));
        assert_eq!(plain("1 < 2 <!-- note -->ok <unknown>"), "1 < 2 ok <unknown>");
        assert_eq!(plain("✦ Play <b>✦</b>✦"), "✦ Play ✦✦");
        assert!(colour("#✦ab").is_none());
        let j = job(
            "a<b>b</b><font weight=\"light\">c</font>",
            14.0,
            Face::default(),
            Color32::WHITE,
            f32::INFINITY,
            1.0,
        );
        assert!(j.sections[1].format.font_id.size > j.sections[0].format.font_id.size);
        set_faces(true);
        let j = job(
            "a<b>b</b><font weight=\"light\">c</font>",
            14.0,
            Face::default(),
            Color32::WHITE,
            f32::INFINITY,
            1.0,
        );
        assert_eq!(j.sections[1].format.font_id, crate::theme::display_bold(12.0));
        assert_eq!(j.sections[2].format.font_id, crate::theme::light(12.0));
        set_faces(false);
    }
}
