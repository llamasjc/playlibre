//! Pictures for image labels and buttons, drawn with egui. Finding and
//! decoding them is [`playlibre_engine::pictures`]; each one is decoded
//! once and kept.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

use bevy_egui::egui;
use playlibre_engine::pictures;

thread_local! {
    static LOADED: RefCell<HashMap<String, Option<(egui::TextureHandle, egui::Vec2)>>> =
        RefCell::new(HashMap::new());
    static SEEN: Cell<pictures::Seen> = const { Cell::new(pictures::Seen::NEVER) };
}

/// Where plain picture names are looked for, first to last.
pub fn set_folders(folders: Vec<PathBuf>) {
    pictures::set_folders(folders);
}

/// The picture called `name`, ready to draw, and its size in pixels.
pub fn texture(ctx: &egui::Context, name: &str) -> Option<(egui::TextureId, egui::Vec2)> {
    texture_sampled(ctx, name, false)
}

pub fn texture_sampled(
    ctx: &egui::Context,
    name: &str,
    pixelated: bool,
) -> Option<(egui::TextureId, egui::Vec2)> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.starts_with(playlibre_script::drawn::PREFIX) {
        return drawn_texture(ctx, name);
    }
    LOADED.with(|loaded| {
        let mut loaded = loaded.borrow_mut();
        let mut seen = SEEN.get();
        match seen.check() {
            // A different game: names may mean other files now.
            pictures::Forget::All => loaded.clear(),
            // Files came from the Hub: pictures shown already stay.
            pictures::Forget::Missing => loaded.retain(|_, p| p.is_some()),
            pictures::Forget::Nothing => {}
        }
        SEEN.set(seen);
        let key = if pixelated { format!("{name}\u{1}pixelated") } else { name.to_owned() };
        let slot = loaded.entry(key).or_insert_with(|| {
            let (size, pixels) = pictures::decode_png(&pictures::bytes_for(name)?)?;
            let picture = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
            let options =
                if pixelated { egui::TextureOptions::NEAREST } else { egui::TextureOptions::LINEAR };
            let handle = ctx.load_texture(format!("image:{name}"), picture, options);
            Some((handle, egui::vec2(size[0] as f32, size[1] as f32)))
        });
        slot.as_ref().map(|(handle, size)| (handle.id(), *size))
    })
}

thread_local! {
    /// Pictures scripts draw, uploaded: by name, the version uploaded and its texture.
    static DRAWN: RefCell<HashMap<String, (u64, egui::TextureHandle)>> = RefCell::new(HashMap::new());
}

/// A picture a script draws (an EditableImage), uploaded again when it changed.
fn drawn_texture(ctx: &egui::Context, name: &str) -> Option<(egui::TextureId, egui::Vec2)> {
    let drawn = playlibre_script::drawn::image(name)?;
    let [w, h] = drawn.size;
    if w == 0 || h == 0 || drawn.rgba.len() < w * h * 4 {
        return None;
    }
    let size = egui::vec2(w as f32, h as f32);
    DRAWN.with_borrow_mut(|uploaded| {
        let picture = || egui::ColorImage::from_rgba_unmultiplied([w, h], &drawn.rgba[..w * h * 4]);
        match uploaded.get_mut(name) {
            Some((version, handle)) => {
                if *version != drawn.version {
                    // Written over in place: replacing the whole texture makes a
                    // new one, which can miss the frame it's made in, and the
                    // picture blinks out (the minimap flickered as it redrew).
                    if handle.size() == [w, h] {
                        handle.set_partial([0, 0], picture(), egui::TextureOptions::LINEAR);
                    } else {
                        handle.set(picture(), egui::TextureOptions::LINEAR);
                    }
                    *version = drawn.version;
                }
                Some((handle.id(), size))
            }
            None => {
                let handle =
                    ctx.load_texture(format!("drawn:{name}"), picture(), egui::TextureOptions::LINEAR);
                let id = handle.id();
                uploaded.insert(name.to_owned(), (drawn.version, handle));
                Some((id, size))
            }
        }
    })
}

/// Where a picture of `size` goes in `rect`, and which part of it shows,
/// for each way of scaling it.
pub fn placement(
    rect: egui::Rect,
    size: egui::Vec2,
    scale: playlibre_instance::ScaleType,
) -> (egui::Rect, egui::Rect) {
    use playlibre_instance::ScaleType;
    let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    if size.x <= 0.0 || size.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return (rect, full);
    }
    let fit = (rect.width() / size.x).min(rect.height() / size.y);
    match scale {
        ScaleType::Stretch | ScaleType::Slice | ScaleType::Tile => (rect, full),
        ScaleType::Fit => (egui::Rect::from_center_size(rect.center(), size * fit), full),
        ScaleType::Crop => {
            // Cover the box; show the middle of the picture.
            let cover = (rect.width() / size.x).max(rect.height() / size.y);
            let shown = egui::vec2(rect.width() / (size.x * cover), rect.height() / (size.y * cover));
            let min = egui::pos2((1.0 - shown.x) / 2.0, (1.0 - shown.y) / 2.0);
            (rect, egui::Rect::from_min_size(min, shown))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::ScaleType;

    #[test]
    fn pictures_fit_crop_and_stretch() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let square = egui::vec2(64.0, 64.0);
        let (at, uv) = placement(rect, square, ScaleType::Fit);
        assert_eq!(at, egui::Rect::from_min_size(egui::pos2(50.0, 0.0), egui::vec2(100.0, 100.0)));
        assert_eq!(uv.size(), egui::vec2(1.0, 1.0));
        let (at, uv) = placement(rect, square, ScaleType::Crop);
        assert_eq!(at, rect);
        assert_eq!(uv, egui::Rect::from_min_max(egui::pos2(0.0, 0.25), egui::pos2(1.0, 0.75)));
        assert_eq!(placement(rect, square, ScaleType::Stretch).0, rect);
    }
}
