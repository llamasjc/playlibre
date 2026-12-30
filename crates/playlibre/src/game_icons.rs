//! Games' own icons, from the Hub, drawn where the made-up picture of a
//! game's blocks goes when it has none. Each icon is fetched in the
//! background.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bevy_egui::egui;
use playlibre_hub::{HubClient, MediaRef};

/// An icon and its copies at half the size, a quarter and so on: one is
/// drawn near its own size, or it would come out jagged on a small tile.
type Sizes = Vec<([usize; 2], Vec<u8>)>;
type Fetched = Arc<Mutex<HashMap<String, Option<Sizes>>>>;

thread_local! {
    static TEXTURES: std::cell::RefCell<HashMap<(String, usize), egui::TextureHandle>> =
        std::cell::RefCell::new(HashMap::new());
    static DRAWN: std::cell::RefCell<HashMap<String, u64>> = std::cell::RefCell::new(HashMap::new());
    static WARNED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

const MOST: usize = if crate::MOBILE { 48 } else { 256 };

fn trim(all: &mut HashMap<String, Option<Sizes>>, pass: u64) {
    let low = playlibre_engine::MEMORY_LOW.load(std::sync::atomic::Ordering::Relaxed);
    let warned = WARNED.replace(low) != low;
    let kept = all.values().filter(|s| s.is_some()).count();
    if kept <= MOST && !warned {
        return;
    }
    DRAWN.with_borrow_mut(|drawn| {
        let mut old: Vec<(u64, String)> = all
            .iter()
            .filter(|(_, s)| s.is_some())
            .map(|(key, _)| (drawn.get(key).copied().unwrap_or(0), key.clone()))
            .filter(|(at, _)| *at + 1 < pass)
            .collect();
        old.sort_unstable();
        let extra = if warned { old.len() } else { kept - MOST };
        for (_, key) in old.into_iter().take(extra) {
            all.remove(&key);
            drawn.remove(&key);
            TEXTURES.with_borrow_mut(|t| t.retain(|(k, _), _| *k != key));
        }
    });
}

fn fetched() -> &'static Fetched {
    static FETCHED: std::sync::OnceLock<Fetched> = std::sync::OnceLock::new();
    FETCHED.get_or_init(Fetched::default)
}

/// The halved copies kept of each icon.
const COPIES: u32 = 4;

/// The icon for a game, once it has arrived, to draw `pixels` high.
fn icon(ctx: &egui::Context, game_id: &str, media: &[MediaRef], pixels: f32) -> Option<egui::TextureHandle> {
    let m = media.iter().find(|m| m.slot == 0)?;
    let key = format!("{game_id}/{}", m.version);
    let mut all = fetched().lock().unwrap();
    match all.get(&key) {
        // Still on its way.
        None if all.contains_key(&key) => None,
        None => {
            all.insert(key.clone(), None);
            drop(all);
            let (id, m, key2) = (game_id.to_owned(), *m, key.clone());
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let bytes = crate::offline::icon(&id, m.slot, m.version).or_else(|| {
                    let bytes = HubClient::new(&playlibre_hub::hub_address()).media(&id, &m).ok()?;
                    crate::offline::keep_icon(&id, m.slot, m.version, &bytes);
                    Some(bytes)
                });
                let decoded = bytes.and_then(|bytes| playlibre_engine::pictures::decode_png(&bytes));
                if decoded.is_none() {
                    std::thread::sleep(std::time::Duration::from_secs(15));
                }
                let sizes = decoded.map(|icon| {
                    let mut sizes = vec![icon];
                    for _ in 0..COPIES {
                        let (size, rgba) = sizes.last().unwrap();
                        sizes.push(playlibre_engine::pictures::smaller(*size, rgba.clone(), 1));
                    }
                    sizes
                });
                let mut all = fetched().lock().unwrap();
                match sizes {
                    Some(sizes) => {
                        all.insert(key2, Some(sizes));
                    }
                    // Asked for again next time it is drawn.
                    None => {
                        all.remove(&key2);
                    }
                }
                ctx2.request_repaint();
            });
            None
        }
        Some(Some(sizes)) => {
            let pass = ctx.cumulative_pass_nr();
            DRAWN.with_borrow_mut(|d| d.insert(key.clone(), pass));
            // The smallest that isn't blown up by much.
            let which = sizes.iter().rposition(|(s, _)| s[1] as f32 >= pixels * 0.85).unwrap_or(0);
            let (size, rgba) = &sizes[which];
            let texture = TEXTURES.with_borrow_mut(|t| {
                let made = t.entry((key, which)).or_insert_with_key(|(key, which)| {
                    let image = egui::ColorImage::from_rgba_unmultiplied(*size, rgba);
                    let label = format!("game-icon:{key}/{which}");
                    ctx.load_texture(label, image, egui::TextureOptions::LINEAR)
                });
                made.clone()
            });
            trim(&mut all, pass);
            Some(texture)
        }
        Some(None) => None,
    }
}

/// Paints a game's icon over `rect` (cut to fill it), or its blocks when it
/// has no icon (or it hasn't arrived yet).
pub fn paint(painter: &egui::Painter, rect: egui::Rect, game_id: &str, media: &[MediaRef]) {
    // It covers the rect, so it is as high as the longer side.
    let pixels = rect.width().max(rect.height()) * painter.ctx().pixels_per_point();
    let Some(texture) = icon(painter.ctx(), game_id, media, pixels) else {
        crate::menu::paint_blocks(painter, rect, game_id);
        return;
    };
    // Cover: the middle of the square icon, as wide as the rect.
    let aspect = rect.width() / rect.height().max(1.0);
    let uv = if aspect >= 1.0 {
        let h = 1.0 / aspect;
        egui::Rect::from_min_max(egui::pos2(0.0, 0.5 - h / 2.0), egui::pos2(1.0, 0.5 + h / 2.0))
    } else {
        let w = aspect;
        egui::Rect::from_min_max(egui::pos2(0.5 - w / 2.0, 0.0), egui::pos2(0.5 + w / 2.0, 1.0))
    };
    painter.image(texture.id(), rect, uv, egui::Color32::WHITE);
}
