use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use bevy_egui::egui::epaint::{ClippedShape, TextShape};
use bevy_egui::egui::layers::ShapeIdx;
use bevy_egui::egui::{
    Color32, ColorImage, Context, LayerId, Pos2, Rect, Shape, TextureHandle, TextureOptions, Vec2,
};

pub const FONT: &[u8] = include_bytes!("../assets/emoji/emoji.ttf");

const SIZES: [usize; 3] = [72, 36, 18];

struct Pack {
    bytes: Cow<'static, [u8]>,
    index: HashMap<String, (usize, usize)>,
}

static PACK: OnceLock<Pack> = OnceLock::new();
type Textures = HashMap<(String, usize), Option<TextureHandle>>;

static TEXTURES: Mutex<Option<Textures>> = Mutex::new(None);

fn read(bytes: Cow<'static, [u8]>) -> Pack {
    let mut index = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let len = bytes[at] as usize;
        let Some(key) = bytes.get(at + 1..at + 1 + len).and_then(|k| std::str::from_utf8(k).ok()) else {
            break;
        };
        let Some(size) = bytes.get(at + 1 + len..at + 5 + len) else { break };
        let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
        let start = at + 5 + len;
        index.insert(key.to_owned(), (start, size));
        at = start + size;
    }
    Pack { bytes, index }
}

fn pack() -> Option<&'static Pack> {
    #[cfg(not(target_arch = "wasm32"))]
    PACK.get_or_init(|| read(Cow::Borrowed(include_bytes!("../assets/emoji/emoji.bin"))));
    PACK.get()
}

#[cfg(target_arch = "wasm32")]
pub fn add(bytes: Vec<u8>) {
    let _ = PACK.set(read(Cow::Owned(bytes)));
}

struct Found {
    layer: LayerId,
    index: usize,
    pictures: Vec<(String, usize, Rect, Color32)>,
}

pub fn paint(ctx: &Context) {
    let Some(pack) = pack() else { return };
    let scale = ctx.pixels_per_point();
    let layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    let mut found = Vec::new();
    ctx.graphics(|g| {
        for &layer in &layers {
            let Some(list) = g.get(layer) else { continue };
            for (index, clipped) in list.all_entries().enumerate() {
                let mut pictures = Vec::new();
                find(&clipped.shape, pack, scale, &mut pictures);
                if !pictures.is_empty() {
                    found.push(Found { layer, index, pictures });
                }
            }
        }
    });
    if found.is_empty() {
        return;
    }
    let mut textures = TEXTURES.lock().unwrap();
    let textures = textures.get_or_insert_with(HashMap::new);
    let mut shapes: Vec<(LayerId, usize, Vec<Shape>)> = Vec::new();
    for Found { layer, index, pictures } in found {
        let mut images = Vec::new();
        for (key, level, rect, tint) in pictures {
            let texture =
                textures.entry((key.clone(), level)).or_insert_with(|| load(ctx, pack, &key, level)).as_ref();
            if let Some(texture) = texture {
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                images.push(Shape::image(texture.id(), rect, uv, tint));
            }
        }
        shapes.push((layer, index, images));
    }
    ctx.graphics_mut(|g| {
        for (layer, index, images) in shapes {
            let Some(list) = g.get_mut(layer) else { continue };
            list.mutate_shape(ShapeIdx(index), |clipped: &mut ClippedShape| {
                let shape = std::mem::replace(&mut clipped.shape, Shape::Noop);
                let mut all = Vec::with_capacity(images.len() + 1);
                all.push(shape);
                all.extend(images);
                clipped.shape = Shape::Vec(all);
            });
        }
    });
}

/// Whether any of `shapes` has emoji in it, which [`paint`] would draw.
pub fn any(ctx: &Context, shapes: &[ClippedShape]) -> bool {
    let Some(pack) = pack() else { return false };
    let mut pictures = Vec::new();
    shapes.iter().any(|s| {
        find(&s.shape, pack, ctx.pixels_per_point(), &mut pictures);
        !pictures.is_empty()
    })
}

fn find(shape: &Shape, pack: &Pack, scale: f32, out: &mut Vec<(String, usize, Rect, Color32)>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|s| find(s, pack, scale, out)),
        Shape::Text(text) => find_in_text(text, pack, scale, out),
        _ => {}
    }
}

fn find_in_text(text: &TextShape, pack: &Pack, scale: f32, out: &mut Vec<(String, usize, Rect, Color32)>) {
    if text.angle != 0.0 || text.galley.job.text.chars().all(|c| (c as u32) < 0x2000) {
        return;
    }
    let mut tint = Color32::WHITE.gamma_multiply(text.opacity_factor);
    if let Some(colour) = text.override_text_color {
        tint = tint.gamma_multiply(colour.a() as f32 / 255.0);
    }
    for row in &text.galley.rows {
        let glyphs = &row.row.glyphs;
        let mut i = 0;
        while i < glyphs.len() {
            let glyph = &glyphs[i];
            if glyph.advance_width <= 0.0 || !glyph.uv_rect.is_nothing() || (glyph.chr as u32) < 0x80 {
                i += 1;
                continue;
            }
            let mut key = String::from(glyph.chr);
            let mut j = i + 1;
            while j < glyphs.len() && glyphs[j].advance_width <= 0.0 {
                if glyphs[j].chr != '\u{FE0F}' {
                    key.push(glyphs[j].chr);
                }
                j += 1;
            }
            if !pack.index.contains_key(&key) {
                key = String::from(glyph.chr);
            }
            if pack.index.contains_key(&key) {
                let em = glyph.advance_width / 1.2;
                let centre = text.pos.to_vec2()
                    + row.pos.to_vec2()
                    + Vec2::new(glyph.pos.x + glyph.advance_width / 2.0, glyph.pos.y - 0.35 * em);
                let rect = Rect::from_center_size(centre.to_pos2(), Vec2::splat(em));
                let pixels = em * scale;
                let level = SIZES.iter().rposition(|&s| s as f32 >= pixels).unwrap_or(0);
                out.push((key, level, rect, tint));
            }
            i = j;
        }
    }
}

fn load(ctx: &Context, pack: &Pack, key: &str, level: usize) -> Option<TextureHandle> {
    let &(start, len) = pack.index.get(key)?;
    let (mut size, mut pixels) = playlibre_engine::pictures::decode_png(pack.bytes.get(start..start + len)?)?;
    for _ in 0..level {
        (size, pixels) = half(size, &pixels);
    }
    let image = ColorImage::from_rgba_unmultiplied(size, &pixels);
    Some(ctx.load_texture(format!("emoji:{key}:{level}"), image, TextureOptions::LINEAR))
}

fn half([w, h]: [usize; 2], pixels: &[u8]) -> ([usize; 2], Vec<u8>) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let at = (((y * 2 + dy).min(h - 1)) * w + (x * 2 + dx).min(w - 1)) * 4;
                let a = pixels[at + 3] as u32;
                for c in 0..3 {
                    sum[c] += pixels[at + c] as u32 * a;
                }
                sum[3] += a;
            }
            let at = (y * nw + x) * 4;
            for c in 0..3 {
                out[at + c] = sum[c].checked_div(sum[3]).unwrap_or(0) as u8;
            }
            out[at + 3] = (sum[3] / 4) as u8;
        }
    }
    ([nw, nh], out)
}
