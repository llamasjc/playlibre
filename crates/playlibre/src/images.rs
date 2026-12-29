//! Pictures for image labels and buttons, drawn with egui. Finding and
//! decoding them is [`playlibre_engine::pictures`]; each one is decoded
//! once and kept. Big ones are decoded away from the frame, which a menu
//! full of them would otherwise hold up; they show once they are ready.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, block_on, poll_once};
use bevy_egui::egui;
use playlibre_engine::pictures;

thread_local! {
    static LOADED: RefCell<HashMap<String, Loaded>> = RefCell::new(HashMap::new());
    static SEEN: Cell<pictures::Seen> = const { Cell::new(pictures::Seen::NEVER) };
    /// Smaller copies of pictures drawn much smaller than they are, by name
    /// and how many times they were halved.
    static SMALLER: RefCell<HashMap<(String, u32), Smaller>> = RefCell::new(HashMap::new());
}

enum Smaller {
    Making(Task<Option<egui::ColorImage>>),
    /// Uploaded, and in which pass: it can be drawn from the next one.
    Ready(Spot, u64),
    Failed,
}

/// A picture ready to draw: its texture, its whole size in pixels, and
/// where it is in the texture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub texture: egui::TextureId,
    pub size: egui::Vec2,
    pub uv: egui::Rect,
}

impl Found {
    /// `uv`, a part of the picture, as a part of its texture.
    pub fn uv(&self, uv: egui::Rect) -> egui::Rect {
        let at = |p: egui::Pos2| self.uv.min + p.to_vec2() * self.uv.size();
        egui::Rect::from_min_max(at(uv.min), at(uv.max))
    }
}

const WHOLE: egui::Rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

/// Where an uploaded picture is: a texture of its own, or a place on a
/// shared sheet.
struct Spot {
    texture: egui::TextureId,
    uv: egui::Rect,
    _own: Option<egui::TextureHandle>,
}

/// Small pictures share sheets, drawn in one batch.
const SHEET: usize = 1024;
const ON_SHEET: usize = 128;

struct Sheet {
    handle: egui::TextureHandle,
    /// Rows of pictures: where each starts, how tall it is and how far
    /// along it is used.
    rows: Vec<[usize; 3]>,
    used: usize,
}

impl Sheet {
    fn room(&mut self, w: usize, h: usize) -> Option<[usize; 2]> {
        if let Some(row) = self.rows.iter_mut().find(|r| r[1] >= h && r[1] <= h * 2 && r[2] + w <= SHEET) {
            row[2] += w;
            return Some([row[2] - w, row[0]]);
        }
        if self.used + h > SHEET {
            return None;
        }
        self.rows.push([self.used, h, w]);
        self.used += h;
        Some([0, self.used - h])
    }
}

thread_local! {
    /// Smooth and pixelated.
    static SHEETS: RefCell<[Option<Sheet>; 2]> = const { RefCell::new([None, None]) };
}

/// `picture` with its edge pixels repeated round it.
fn bordered(picture: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = picture.size;
    let mut out = egui::ColorImage::filled([w + 2, h + 2], egui::Color32::TRANSPARENT);
    for y in 0..h + 2 {
        let from = y.clamp(1, h) - 1;
        for x in 0..w + 2 {
            out.pixels[y * (w + 2) + x] = picture.pixels[from * w + x.clamp(1, w) - 1];
        }
    }
    out
}

fn upload(
    ctx: &egui::Context,
    label: String,
    picture: egui::ColorImage,
    options: egui::TextureOptions,
) -> Spot {
    let [w, h] = picture.size;
    if w > 0 && h > 0 && w <= ON_SHEET && h <= ON_SHEET {
        let which = (options.magnification == egui::TextureFilter::Nearest) as usize;
        let placed = SHEETS.with_borrow_mut(|sheets| {
            let sheet = sheets[which].get_or_insert_with(|| Sheet {
                handle: ctx.load_texture(
                    format!("pictures{which}"),
                    egui::ColorImage::filled([SHEET, SHEET], egui::Color32::TRANSPARENT),
                    options,
                ),
                rows: Vec::new(),
                used: 0,
            });
            let [x, y] = sheet.room(w + 2, h + 2)?;
            sheet.handle.set_partial([x, y], bordered(&picture), options);
            let px = |x: usize, y: usize| egui::pos2(x as f32, y as f32) / SHEET as f32;
            Some(Spot {
                texture: sheet.handle.id(),
                uv: egui::Rect::from_min_max(px(x + 1, y + 1), px(x + 1 + w, y + 1 + h)),
                _own: None,
            })
        });
        if let Some(spot) = placed {
            return spot;
        }
    }
    let handle = ctx.load_texture(label, picture, options);
    Spot { texture: handle.id(), uv: WHOLE, _own: Some(handle) }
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
pub fn copy(ctx: &egui::Context, name: &str, sampled: Sampled) -> Option<Found> {
    match sampled {
        Sampled::Pixelated => texture_sampled(ctx, name, true),
        Sampled::Halved(times) => texture_smaller(ctx, name, times),
    }
}

/// [`texture`], as a copy halved `times` over (see [`halvings`]). Copies are
/// made away from the frame; until one is ready the picture itself is given.
pub fn texture_smaller(ctx: &egui::Context, name: &str, times: u32) -> Option<Found> {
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
                    Smaller::Ready(upload(ctx, label, picture, egui::TextureOptions::LINEAR), pass)
                }
                None => Smaller::Failed,
            };
        }
        match slot {
            Smaller::Ready(spot, made) if pass > *made => {
                Some(Found { texture: spot.texture, uv: spot.uv, ..whole })
            }
            _ => Some(whole),
        }
    })
}

enum Loaded {
    Decoding(Task<Option<egui::ColorImage>>),
    Ready(Spot, egui::Vec2),
    Missing,
}

/// Pictures with at most this many pixels are decoded at once: it takes
/// about a millisecond, and icons that change as they are pointed at don't
/// go missing for a frame.
const SMALL: usize = 256 * 256;
/// The same for files that don't say their size where a PNG does, in bytes.
const SMALL_FILE: usize = 16 * 1024;

fn small(bytes: &[u8]) -> bool {
    match bytes {
        [0x89, b'P', b'N', b'G', _, _, _, _, _, _, _, _, b'I', b'H', b'D', b'R', rest @ ..]
            if rest.len() >= 8 =>
        {
            let side = |at: usize| u32::from_be_bytes([rest[at], rest[at + 1], rest[at + 2], rest[at + 3]]);
            side(0) as usize * side(4) as usize <= SMALL
        }
        _ => bytes.len() <= SMALL_FILE,
    }
}

fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let (size, pixels) = pictures::decode_png(bytes)?;
    Some(egui::ColorImage::from_rgba_unmultiplied(size, &pixels))
}

/// Where plain picture names are looked for, first to last.
pub fn set_folders(folders: Vec<PathBuf>) {
    pictures::set_folders(folders);
}

/// The picture called `name`, ready to draw, and its size in pixels.
pub fn texture(ctx: &egui::Context, name: &str) -> Option<Found> {
    texture_sampled(ctx, name, false)
}

pub fn texture_sampled(ctx: &egui::Context, name: &str, pixelated: bool) -> Option<Found> {
    forget_drawn();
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
                SHEETS.set([None, None]);
            }
            // Files came from the Hub: pictures shown already stay.
            pictures::Forget::Missing => loaded.retain(|_, p| !matches!(p, Loaded::Missing)),
            pictures::Forget::Nothing => {}
        }
        SEEN.set(seen);
        let key = if pixelated { format!("{name}\u{1}pixelated") } else { name.to_owned() };
        let ready = |picture: Option<egui::ColorImage>| {
            let Some(picture) = picture else { return Loaded::Missing };
            let size = egui::vec2(picture.size[0] as f32, picture.size[1] as f32);
            let options =
                if pixelated { egui::TextureOptions::NEAREST } else { egui::TextureOptions::LINEAR };
            Loaded::Ready(upload(ctx, format!("image:{name}"), picture, options), size)
        };
        let slot = loaded.entry(key).or_insert_with(|| match pictures::bytes_for(name) {
            Some(bytes) if small(&bytes) => ready(decode(&bytes)),
            Some(bytes) => {
                let pool = AsyncComputeTaskPool::get_or_init(TaskPool::default);
                Loaded::Decoding(pool.spawn(async move { decode(&bytes) }))
            }
            None => Loaded::Missing,
        });
        if let Loaded::Decoding(task) = slot {
            if task.is_finished() {
                *slot = ready(block_on(poll_once(task)).flatten());
            } else {
                ctx.request_repaint();
            }
        }
        match slot {
            Loaded::Ready(spot, size) => Some(Found { texture: spot.texture, size: *size, uv: spot.uv }),
            _ => None,
        }
    })
}

thread_local! {
    /// Pictures scripts draw, uploaded: by name, the version uploaded and its texture.
    static DRAWN: RefCell<HashMap<String, (u64, egui::TextureHandle)>> = RefCell::new(HashMap::new());
    static DRAWN_SEEN: Cell<u64> = const { Cell::new(0) };
}

fn forget_drawn() {
    let changes = playlibre_script::drawn::changes();
    if DRAWN_SEEN.replace(changes) != changes {
        DRAWN.with_borrow_mut(|d| d.retain(|name, _| playlibre_script::drawn::image(name).is_some()));
    }
}

/// A picture a script draws (an EditableImage), uploaded again when it changed.
fn drawn_texture(ctx: &egui::Context, name: &str) -> Option<Found> {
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
                Some(Found { texture: handle.id(), size, uv: WHOLE })
            }
            None => {
                let handle =
                    ctx.load_texture(format!("drawn:{name}"), picture(), egui::TextureOptions::LINEAR);
                let id = handle.id();
                uploaded.insert(name.to_owned(), (drawn.version, handle));
                Some(Found { texture: id, size, uv: WHOLE })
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

    #[test]
    fn small_pictures_share_a_sheet() {
        SHEETS.set([None, None]);
        let ctx = egui::Context::default();
        let picture = |w, h, c| egui::ColorImage::filled([w, h], c);
        let red = upload(&ctx, "a".into(), picture(16, 8, egui::Color32::RED), egui::TextureOptions::LINEAR);
        let blue =
            upload(&ctx, "b".into(), picture(16, 8, egui::Color32::BLUE), egui::TextureOptions::LINEAR);
        let big =
            upload(&ctx, "c".into(), picture(300, 8, egui::Color32::BLUE), egui::TextureOptions::LINEAR);
        let sharp =
            upload(&ctx, "d".into(), picture(16, 8, egui::Color32::RED), egui::TextureOptions::NEAREST);
        assert_eq!(red.texture, blue.texture);
        assert!(big.texture != red.texture && sharp.texture != red.texture);
        assert_eq!(big.uv, WHOLE);
        assert!(!red.uv.intersects(blue.uv.expand(0.5 / SHEET as f32)));
        assert_eq!(red.uv.size() * SHEET as f32, egui::vec2(16.0, 8.0));
        let found = Found { texture: red.texture, size: egui::vec2(16.0, 8.0), uv: red.uv };
        assert_eq!(found.uv(WHOLE), red.uv);
        let edged = bordered(&egui::ColorImage::new([2, 1], vec![egui::Color32::RED, egui::Color32::BLUE]));
        assert_eq!(edged.size, [4, 3]);
        assert_eq!(
            edged.pixels[..4],
            [egui::Color32::RED, egui::Color32::RED, egui::Color32::BLUE, egui::Color32::BLUE]
        );
        SHEETS.set([None, None]);
    }

    #[test]
    fn big_pictures_are_decoded_away_from_the_frame() {
        let folder = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/icons"));
        assert!(small(&std::fs::read(folder.join("playlibre-48.png")).unwrap()));
        assert!(!small(&std::fs::read(folder.join("playlibre-512.png")).unwrap()));
        let ctx = egui::Context::default();
        let shown = |name: &str| texture(&ctx, name).map(|f| f.size.x);
        set_folders(vec![folder]);
        assert_eq!(shown("playlibre-48.png"), Some(48.0));
        assert_eq!(shown("missing.png"), None);
        assert_eq!(shown("playlibre-512.png"), None);
        let began = std::time::Instant::now();
        while shown("playlibre-512.png").is_none() && began.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(shown("playlibre-512.png"), Some(512.0));
    }
}
