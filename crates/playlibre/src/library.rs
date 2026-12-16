//! The creators' library on the Create page: put pictures, sounds, meshes
//! and animations on the Hub, get a number for each, and use it in any game
//! as `rbxassetid://<number>` (see `playlibre_hub::LibraryItem`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bevy_egui::egui::{self, RichText};
use playlibre_engine::pictures;
use playlibre_hub::{
    LibraryChange, LibraryItem, LibraryKind, LibraryUpload, MAX_LIBRARY_FILE, MAX_LIBRARY_NAME,
    creator_message, library_change_message, library_upload_message,
};

use crate::browse::Platform;
use crate::file_picker::{Picked, Picker};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// The files a creator can put in the library.
const FILES: crate::file_picker::Filter = (
    "Pictures, sounds, meshes and animations",
    &["png", "jpg", "jpeg", "ogg", "wav", "mp3", "obj", "mesh", "rbxm", "rbxmx", "anim"],
);

/// A file picked to put up, before it goes.
struct Draft {
    path: PathBuf,
    kind: LibraryKind,
    name: String,
    about: String,
    listed: bool,
}

/// A file's name, description and listing being changed.
#[derive(Clone)]
struct Editing {
    number: u64,
    name: String,
    about: String,
    listed: bool,
}

#[derive(Default)]
pub struct Library {
    list: Option<Vec<LibraryItem>>,
    list_slot: Slot<Vec<LibraryItem>>,
    loading: bool,
    done: Slot<String>,
    busy: bool,
    status: Option<Result<String, String>>,
    picker: Picker,
    draft: Option<Draft>,
    editing: Option<Editing>,
    sure: Option<u64>,
    filter: Option<LibraryKind>,
    pictures: HashMap<String, Option<egui::TextureHandle>>,
}

fn now_ms() -> i64 {
    playlibre_hub::hub_now_ms()
}

pub fn kind_name(kind: LibraryKind) -> &'static str {
    match kind {
        LibraryKind::Image => t("Picture"),
        LibraryKind::Sound => t("Sound"),
        LibraryKind::Mesh => t("Mesh"),
        LibraryKind::Animation => t("Animation"),
    }
}

fn kind_glyph(kind: LibraryKind) -> &'static str {
    match kind {
        LibraryKind::Image => icon::IMAGE,
        LibraryKind::Sound => icon::SPEAKER_HIGH,
        LibraryKind::Mesh => icon::CUBE,
        LibraryKind::Animation => icon::PERSON_SIMPLE_RUN,
    }
}

/// A file's bytes as the Hub takes them: animations saved by the other
/// engine become a model holding their keyframe sequence.
pub fn file_for_library(kind: LibraryKind, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_LIBRARY_FILE {
        return Err(tf("Files can be at most {n} MB.", &[("n", &(MAX_LIBRARY_FILE / 1024 / 1024))]));
    }
    if kind != LibraryKind::Animation || bytes.first() == Some(&b'{') {
        return Ok(bytes);
    }
    playlibre_rbx::animation_model(&bytes)
        .map(String::into_bytes)
        .ok_or_else(|| t("That file holds no animation.").to_owned())
}

impl Library {
    fn take(&mut self) {
        if let Some(result) = self.list_slot.lock().unwrap().take() {
            self.loading = false;
            match result {
                Ok(list) => self.list = Some(list),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.done.lock().unwrap().take() {
            self.busy = false;
            self.sure = None;
            if result.is_ok() {
                self.list = None;
                self.editing = None;
                self.draft = None;
            }
            self.status = Some(result);
        }
    }

    fn load(&mut self, platform: &Platform) {
        if self.loading {
            return;
        }
        self.loading = true;
        let client = platform.client();
        let out = self.list_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let time = now_ms();
                client.my_library(&id, time, &me.sign(&creator_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn upload(&mut self, platform: &Platform) {
        let Some(draft) = &self.draft else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = None;
        let client = platform.client();
        let out = self.done.clone();
        let (path, kind, name, about, listed) = (
            draft.path.clone(),
            draft.kind,
            draft.name.trim().to_owned(),
            draft.about.trim().to_owned(),
            draft.listed,
        );
        std::thread::spawn(move || {
            let result = (|| {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let file = file_for_library(kind, bytes)?;
                let me = crate::identity()?;
                let player_id = me.player_id();
                let time = now_ms();
                let signature =
                    me.sign(&library_upload_message(&player_id, time, kind, &name, &about, listed, &file));
                let item = client.library_upload(&LibraryUpload {
                    player_id,
                    time,
                    kind,
                    name,
                    about,
                    listed,
                    file: data_encoding::BASE64.encode(&file),
                    signature,
                })?;
                Ok(tf("Put up {name}: use it as {id}", &[("name", &item.name), ("id", &item.content_id())]))
            })();
            *out.lock().unwrap() = Some(result);
        });
    }

    fn change(&mut self, platform: &Platform, number: u64, edit: Editing, remove: bool, said: String) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = None;
        let client = platform.client();
        let out = self.done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let mut c = LibraryChange {
                    player_id: me.player_id(),
                    time: now_ms(),
                    name: edit.name.trim().to_owned(),
                    about: edit.about.trim().to_owned(),
                    listed: edit.listed,
                    remove,
                    signature: String::new(),
                };
                c.signature = me.sign(&library_change_message(number, &c));
                client.change_library(number, &c).map(|_| said)
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// A small picture of an image file, once it has come from the Hub.
    fn picture(&mut self, ctx: &egui::Context, item: &LibraryItem) -> Option<egui::TextureHandle> {
        if let Some(Some(texture)) = self.pictures.get(&item.hash) {
            return Some(texture.clone());
        }
        let Some(bytes) = pictures::bytes_for(&item.address()) else {
            ctx.request_repaint_after(std::time::Duration::from_millis(400));
            return None;
        };
        let texture = pictures::decode_png(&bytes).map(|(size, rgba)| {
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
            ctx.load_texture(format!("library:{}", item.hash), image, egui::TextureOptions::LINEAR)
        });
        self.pictures.insert(item.hash.clone(), texture.clone());
        texture
    }
}

/// The Library section of the Create page.
pub fn library(state: &mut Library, ui: &mut egui::Ui, platform: &Platform) {
    if platform.account.is_none() {
        return;
    }
    state.take();
    if state.list.is_none() && !state.loading {
        state.load(platform);
    }
    if state.loading || state.busy || state.picker.is_open() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    match state.picker.poll() {
        Some(Picked::File(path)) => {
            let ending = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
            match LibraryKind::of_ending(ending) {
                Some(kind) => {
                    let name: String = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .chars()
                        .take(MAX_LIBRARY_NAME)
                        .collect();
                    state.draft = Some(Draft { path, kind, name, about: String::new(), listed: false });
                    state.status = None;
                }
                None => state.status = Some(Err(t("That kind of file can't go in the library.").to_owned())),
            }
        }
        Some(Picked::Unavailable) => {
            state.status = Some(Err(t(
                "No file picker could be opened here. Put files up from playlibre.net or a computer.",
            )
            .to_owned()));
        }
        Some(Picked::Cancelled) | None => {}
    }
    ui.add_space(20.0);
    ui.horizontal(|ui| {
        theme::heading(ui, t("Library"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ready = !state.busy && !state.picker.is_open();
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("{} {}", icon::UPLOAD_SIMPLE, t("Put up a file…"))),
                )
                .on_hover_text(t("A picture, sound, mesh or animation to use in your games"))
                .clicked()
            {
                state.picker.open_for(&crate::games_dir(), "Put a file in the library", FILES);
            }
        });
    });
    ui.label(
        RichText::new(t("Put pictures, sounds, meshes and animations on the Hub once, then use them in any game by number: type the number where a game asks for a picture, sound, mesh or animation, or set it from a script."))
            .color(theme::MUTED),
    );
    if let Some(status) = &state.status {
        match status {
            Ok(said) => theme::status(ui, theme::GREEN, said),
            Err(why) => theme::status(ui, theme::RED, why),
        };
    }
    draft(state, ui, platform);
    let Some(list) = state.list.clone() else {
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        return;
    };
    if list.is_empty() {
        ui.label(RichText::new(t("Nothing in your library yet.")).color(theme::MUTED));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut state.filter, None, t("Everything"));
        for kind in LibraryKind::ALL {
            ui.selectable_value(&mut state.filter, Some(kind), kind_name(kind));
        }
    });
    ui.add_space(6.0);
    let filter = state.filter;
    for item in list.iter().filter(|i| filter.is_none_or(|k| k == i.kind)) {
        row(state, ui, platform, item);
    }
}

fn draft(state: &mut Library, ui: &mut egui::Ui, platform: &Platform) {
    let Some(d) = &mut state.draft else { return };
    let mut send = false;
    let mut cancel = false;
    theme::panel().show(ui, |ui| {
        ui.label(
            RichText::new(format!("{} {}", kind_glyph(d.kind), d.path.display())).color(theme::HEADING),
        );
        egui::Grid::new("library-draft").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t("Kind"));
            ui.label(kind_name(d.kind));
            ui.end_row();
            ui.label(t("Name"));
            ui.add(egui::TextEdit::singleline(&mut d.name).char_limit(MAX_LIBRARY_NAME).desired_width(320.0));
            ui.end_row();
            ui.label(t("Description"));
            ui.add(egui::TextEdit::multiline(&mut d.about).char_limit(1000).desired_rows(2).desired_width(320.0));
            ui.end_row();
            ui.label(t("Listed"));
            ui.checkbox(&mut d.listed, t("Others can find it when they look through the library"));
            ui.end_row();
        });
        ui.label(
            RichText::new(t("Every file can be used by its number in any game. Files are checked by moderators; breaking the rules can get an account banned."))
                .color(theme::MUTED)
                .small(),
        );
        ui.horizontal(|ui| {
            let ready = !state.busy && !d.name.trim().is_empty();
            send = ui.add_enabled(ready, egui::Button::new(format!("{} {}", icon::UPLOAD_SIMPLE, t("Put up")))).clicked();
            cancel = ui.add_enabled(!state.busy, egui::Button::new(t("Cancel"))).clicked();
            if state.busy {
                ui.spinner();
            }
        });
    });
    ui.add_space(8.0);
    if send {
        state.upload(platform);
    }
    if cancel {
        state.draft = None;
    }
}

fn size(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else {
        format!("{} KB", n.div_ceil(1024))
    }
}

fn row(state: &mut Library, ui: &mut egui::Ui, platform: &Platform, item: &LibraryItem) {
    let editing = state.editing.as_ref().filter(|e| e.number == item.number).cloned();
    let picture = if item.kind == LibraryKind::Image { state.picture(ui.ctx(), item) } else { None };
    theme::panel().show(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
            match &picture {
                Some(texture) => {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    let [w, h] = texture.size().map(|s| s as f32);
                    let scale = (rect.width() / w).min(rect.height() / h);
                    let shown = egui::Rect::from_center_size(rect.center(), egui::vec2(w * scale, h * scale));
                    ui.painter().image(texture.id(), shown, uv, egui::Color32::WHITE);
                }
                None => {
                    ui.painter().rect_filled(rect, 8.0, theme::see_through(255, 255, 255, 18));
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        kind_glyph(item.kind),
                        egui::FontId::proportional(22.0),
                        theme::MUTED,
                    );
                }
            }
            ui.vertical(|ui| {
                ui.label(RichText::new(&item.name).font(theme::display(16.0)).color(theme::HEADING));
                let bits = [
                    kind_name(item.kind).to_owned(),
                    size(item.size),
                    t(if item.listed { "Listed" } else { "Not listed" }).to_owned(),
                    crate::browse::ago(item.created_secs_ago),
                ];
                ui.label(RichText::new(bits.join(" · ")).color(theme::MUTED));
                ui.label(RichText::new(item.content_id()).monospace().color(theme::HEADING));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::tool_button(ui, icon::PENCIL_SIMPLE, t("Edit"), editing.is_some()).clicked() {
                    state.sure = None;
                    state.editing = if editing.is_some() {
                        None
                    } else {
                        Some(Editing {
                            number: item.number,
                            name: item.name.clone(),
                            about: item.about.clone(),
                            listed: item.listed,
                        })
                    };
                }
                if theme::tool_button(ui, icon::COPY, t("Copy"), false)
                    .on_hover_text(t("Copy its number to paste into a game"))
                    .clicked()
                {
                    ui.ctx().copy_text(item.content_id());
                    state.status = Some(Ok(tf("Copied {id}", &[("id", &item.content_id())])));
                }
            });
        });
        let Some(mut edit) = editing else { return };
        ui.add_space(6.0);
        egui::Grid::new(("library-edit", item.number)).num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t("Name"));
            ui.add(
                egui::TextEdit::singleline(&mut edit.name).char_limit(MAX_LIBRARY_NAME).desired_width(320.0),
            );
            ui.end_row();
            ui.label(t("Description"));
            ui.add(
                egui::TextEdit::multiline(&mut edit.about)
                    .char_limit(1000)
                    .desired_rows(2)
                    .desired_width(320.0),
            );
            ui.end_row();
            ui.label(t("Listed"));
            ui.checkbox(&mut edit.listed, t("Others can find it when they look through the library"));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            let ready = !state.busy && !edit.name.trim().is_empty();
            if ui.add_enabled(ready, egui::Button::new(format!("{} {}", icon::CHECK, t("Save")))).clicked() {
                state.change(platform, item.number, edit.clone(), false, t("Saved.").to_owned());
            }
            let sure = state.sure == Some(item.number);
            let label = if sure { t("Take it out? Games using it stop showing it.") } else { t("Take out") };
            if ui.add_enabled(!state.busy, egui::Button::new(format!("{} {label}", icon::TRASH))).clicked() {
                if sure {
                    state.change(
                        platform,
                        item.number,
                        edit.clone(),
                        true,
                        tf("Took {name} out of the library.", &[("name", &item.name)]),
                    );
                } else {
                    state.sure = Some(item.number);
                }
            }
        });
        state.editing = Some(edit);
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animations_from_the_other_engine_become_models() {
        let json = br#"{"children":[]}"#.to_vec();
        assert_eq!(file_for_library(LibraryKind::Animation, json.clone()).unwrap(), json);
        assert!(file_for_library(LibraryKind::Animation, b"not an animation".to_vec()).is_err());
        assert_eq!(file_for_library(LibraryKind::Image, b"x".to_vec()).unwrap(), b"x");
        assert!(file_for_library(LibraryKind::Sound, vec![0; MAX_LIBRARY_FILE + 1]).is_err());
    }
}
