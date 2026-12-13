//! Draws `VideoFrame`s: the picture at the frame's `TimePosition`.

use std::cell::RefCell;
use std::collections::HashMap;

use bevy_egui::egui;
use playlibre_engine::video::{self, Player};
use playlibre_instance::{InstanceId, InstanceTree};

const MOST_PER_DRAW: usize = 8;
const FORGET_AFTER: u64 = 300;

struct Shown {
    name: String,
    player: Player,
    handle: Option<egui::TextureHandle>,
    used: u64,
}

thread_local! {
    static SHOWN: RefCell<(u64, HashMap<InstanceId, Shown>)> = RefCell::new((0, HashMap::new()));
}

pub fn is_video(tree: &InstanceTree, id: InstanceId) -> bool {
    video::is_video_frame(tree, id)
}

pub fn draw(painter: &egui::Painter, tree: &InstanceTree, id: InstanceId, rect: egui::Rect) {
    let name = video::text(tree, id, "Video");
    let time = video::time_position(tree, id);
    let texture = SHOWN.with_borrow_mut(|(draws, shown)| {
        *draws += 1;
        let now = *draws;
        shown.retain(|_, s| now - s.used < FORGET_AFTER);
        if shown.get(&id).is_none_or(|s| s.name != name) {
            let clip = video::clip(&name)?;
            shown
                .insert(id, Shown { name: name.clone(), player: Player::new(clip), handle: None, used: now });
        }
        let s = shown.get_mut(&id)?;
        s.used = now;
        let changed = s.player.show(time, MOST_PER_DRAW);
        let clip = s.player.clip();
        let size = [clip.width, clip.height];
        let picture = || egui::ColorImage::from_rgba_unmultiplied(size, &s.player.rgba);
        match &mut s.handle {
            Some(handle) if changed => handle.set_partial([0, 0], picture(), egui::TextureOptions::LINEAR),
            Some(_) => {}
            None => {
                s.handle = Some(painter.ctx().load_texture(
                    format!("video:{id:?}"),
                    picture(),
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        s.handle.as_ref().map(|h| h.id())
    });
    let Some(texture) = texture else { return };
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.with_clip_rect(rect.intersect(painter.clip_rect())).image(
        texture,
        rect,
        uv,
        egui::Color32::WHITE,
    );
}
