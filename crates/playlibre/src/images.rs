//! Pictures for image labels and buttons, drawn with egui. Finding and
//! decoding them is [`playlibre_engine::pictures`]; each one is decoded
//! once and kept.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, block_on, poll_once};
use bevy_egui::egui;
use playlibre_engine::pictures;

thread_local! {
    static LOADED: RefCell<HashMap<String, Option<(egui::TextureHandle, egui::Vec2)>>> =
        RefCell::new(HashMap::new());
    static SEEN: Cell<pictures::Seen> = const { Cell::new(pictures::Seen::NEVER) };
    /// Smaller copies of pictures drawn much smaller than they are, by name
    /// and how many times they were halved.
    static SMALLER: RefCell<HashMap<(String, u32), Smaller>> = RefCell::new(HashMap::new());
}

enum Smaller {
    Making(Task<Option<egui::ColorImage>>),
    /// Uploaded, and in which pass: it can be drawn from the next one.
    Ready(egui::TextureHandle, u64),
    Failed,
}

/// The smallest copy of a picture worth making, in pixels.
const SMALLEST: f32 = 8.0;

/// How many times a picture is halved before it is drawn, when `size`
/// pixels of it are shown over `over` pixels of the screen. The graphics
/// card looks at four pixels for each one it draws: a picture shown at less
/// than half its size would skip most of its own and come out jagged.
pub fn halvings(size: egui::Vec2, over: egui::Vec2) -> u32 {
    if size.min_elem() <= 0.0 || over.min_elem() <= 0.0 || !size.is_finite() || !over.is_finite() {
        return 0;
    }
    let shrunk = (size / over).min_elem();
    let most = (size.min_elem() / SMALLEST).max(1.0).log2();
    (shrunk.max(1.0).log2() + 0.25).min(most).max(0.0) as u32
}

/// Which copy of a picture is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sampled {
    /// The picture itself with hard edges between its pixels.
    Pixelated,
    /// Smooth, halved this many times over (see [`halvings`]).
    Halved(u32),
}

/// The picture called `name` as the copy asked for, and its whole size.
pub fn copy(ctx: &egui::Context, name: &str, sampled: Sampled) -> Option<(egui::TextureId, egui::Vec2)> {
    match sampled {
        Sampled::Pixelated => texture_sampled(ctx, name, true),
        Sampled::Halved(times) => texture_smaller(ctx, name, times),
    }
}

/// [`texture`], as a copy halved `times` over (see [`halvings`]). Copies are
/// made away from the frame; until one is ready the picture itself is given.
pub fn texture_smaller(ctx: &egui::Context, name: &str, times: u32) -> Option<(egui::TextureId, egui::Vec2)> {
    let whole = texture(ctx, name)?;
    let name = name.trim();
    if times == 0 || name.starts_with(playlibre_script::drawn::PREFIX) {
        return Some(whole);
    }
    let pass = ctx.cumulative_pass_nr();
    SMALLER.with_borrow_mut(|smaller| {
        let slot = smaller.entry((name.to_owned(), times)).or_insert_with(|| {
            let name = name.to_owned();
            let pool = AsyncComputeTaskPool::get_or_init(TaskPool::default);
            Smaller::Making(pool.spawn(async move {
                let (size, pixels) = pictures::decode_png(&pictures::bytes_for(&name)?)?;
                let (size, pixels) = pictures::smaller(size, pixels, times);
                Some(egui::ColorImage::from_rgba_unmultiplied(size, &pixels))
            }))
        });
        if let Smaller::Making(task) = slot {
            ctx.request_repaint();
            if !task.is_finished() {
                return Some(whole);
            }
            *slot = match block_on(poll_once(task)).flatten() {
                Some(picture) => {
                    let label = format!("image:{name}/{times}");
                    Smaller::Ready(ctx.load_texture(label, picture, egui::TextureOptions::LINEAR), pass)
                }
                None => Smaller::Failed,
            };
        }
        match slot {
            Smaller::Ready(handle, made) if pass > *made => Some((handle.id(), whole.1)),
            _ => Some(whole),
        }
    })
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
            pictures::Forget::All => {
                loaded.clear();
                SMALLER.with_borrow_mut(HashMap::clear);
            }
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
    fn pictures_drawn_small_are_halved_first() {
        let square = |side: f32| egui::vec2(side, side);
        assert_eq!(halvings(square(256.0), square(256.0)), 0);
        assert_eq!(halvings(square(256.0), square(160.0)), 0);
        assert_eq!(halvings(square(256.0), square(128.0)), 1);
        assert_eq!(halvings(square(1024.0), square(40.0)), 4);
        // Never made bigger, never to nothing, and squashed one way only it
        // keeps the pixels the other way.
        assert_eq!(halvings(square(16.0), square(300.0)), 0);
        assert_eq!(halvings(square(16.0), square(1.0)), 1);
        assert_eq!(halvings(square(256.0), egui::vec2(256.0, 16.0)), 0);
        assert_eq!(halvings(square(0.0), square(10.0)), 0);
    }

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
