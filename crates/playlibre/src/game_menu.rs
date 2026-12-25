//! Parts of the menu while playing, shared with the browser version.

use bevy_egui::egui::{self, Color32};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property};

use crate::i18n::t;
use crate::theme;

pub type Row = (String, Vec<(String, String)>, Option<InstanceId>);

pub type Rows = std::rc::Rc<(Vec<Row>, Vec<String>)>;

thread_local! {
    static ROWS: std::cell::RefCell<Option<(u64, Rows)>> = const { std::cell::RefCell::new(None) };
}

pub fn player_rows(tree: &InstanceTree) -> Rows {
    let key = rows_key(tree);
    ROWS.with_borrow_mut(|kept| {
        if let Some((k, rows)) = kept.as_ref()
            && *k == key
        {
            return rows.clone();
        }
        let rows = Rows::new(build_rows(tree));
        *kept = Some((key, rows.clone()));
        rows
    })
}

fn rows_key(tree: &InstanceTree) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |id: InstanceId| {
        for v in [id.to_bits(), tree.revision(id).unwrap_or(0)] {
            h = (h ^ v).wrapping_mul(0x0100_0000_01b3);
        }
    };
    if let Some(teams) = tree.service(ClassKind::Teams) {
        tree.children(teams).unwrap_or_default().iter().for_each(|&t| add(t));
    }
    let Some(players) = tree.service(ClassKind::Players) else { return 0 };
    for &player in tree.children(players).unwrap_or_default() {
        add(player);
        for &c in tree.children(player).unwrap_or_default() {
            add(c);
            if tree.name(c) == Ok("leaderstats") {
                tree.children(c).unwrap_or_default().iter().for_each(|&v| add(v));
            }
        }
    }
    h
}

fn build_rows(tree: &InstanceTree) -> (Vec<Row>, Vec<String>) {
    let Some(players) = tree.service(ClassKind::Players) else { return (Vec::new(), Vec::new()) };
    let mut rows: Vec<Row> = tree
        .children(players)
        .unwrap_or_default()
        .iter()
        .filter(|p| tree.class(**p) == Ok(ClassKind::Player))
        .map(|&player| {
            let stats = tree
                .find_first_child(player, "leaderstats")
                .ok()
                .flatten()
                .map(|folder| {
                    tree.children(folder)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|&v| {
                            let class = tree.class(v).ok()?;
                            let value = match class {
                                ClassKind::IntValue | ClassKind::NumberValue => {
                                    let n = tree.get_number(v, Property::NumberValue)?;
                                    if n.fract() == 0.0 { format!("{n:.0}") } else { format!("{n:.2}") }
                                }
                                ClassKind::StringValue => tree.get_string(v, Property::StringValue)?,
                                ClassKind::BoolValue => {
                                    if tree.get_bool(v, Property::BoolValue)? {
                                        t("Yes").into()
                                    } else {
                                        t("No").into()
                                    }
                                }
                                _ => return None,
                            };
                            Some((tree.name(v).ok()?.to_owned(), value))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let team = tree
                .get_ref(player, Property::Team)
                .filter(|_| tree.get_bool(player, Property::Neutral) == Some(false));
            (tree.name(player).unwrap_or("?").to_owned(), stats, team)
        })
        .collect();
    let columns: Vec<String> =
        rows.iter().flat_map(|(_, s, _)| s.iter().map(|(n, _)| n.clone())).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
    let team_order = |t: Option<InstanceId>| {
        t.and_then(|t| {
            let teams = tree.service(ClassKind::Teams)?;
            tree.children(teams).ok()?.iter().position(|c| *c == t)
        })
        .unwrap_or(usize::MAX)
    };
    let first = |stats: &[(String, String)]| {
        columns
            .first()
            .and_then(|c| stats.iter().find(|(n, _)| n == c))
            .and_then(|(_, v)| v.parse::<f64>().ok())
            .unwrap_or(f64::NEG_INFINITY)
    };
    sort_rows(&mut rows, team_order, first);
    (rows, columns)
}

fn sort_rows(
    rows: &mut [Row],
    team_order: impl Fn(Option<InstanceId>) -> usize,
    first: impl Fn(&[(String, String)]) -> f64,
) {
    rows.sort_by(|a, b| {
        team_order(a.2)
            .cmp(&team_order(b.2))
            .then(first(&b.1).total_cmp(&first(&a.1)))
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
}

pub fn team_colour(tree: &InstanceTree, team: InstanceId) -> Option<Color32> {
    let c = tree.get_color(team, Property::TeamColor)?;
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color32::from_rgb(byte(c.r), byte(c.g), byte(c.b)))
}

pub fn name_colour(name: &str) -> egui::Color32 {
    const COLOURS: [egui::Color32; 8] = [
        egui::Color32::from_rgb(86, 170, 255),
        egui::Color32::from_rgb(110, 214, 92),
        egui::Color32::from_rgb(255, 168, 64),
        egui::Color32::from_rgb(255, 112, 160),
        egui::Color32::from_rgb(178, 132, 255),
        egui::Color32::from_rgb(64, 210, 200),
        egui::Color32::from_rgb(244, 208, 70),
        egui::Color32::from_rgb(255, 104, 92),
    ];
    let hash = name.bytes().fold(2_166_136_261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
    COLOURS[hash as usize % COLOURS.len()]
}

pub fn graphics_picker(ui: &mut egui::Ui, quality: &mut playlibre_engine::view::GraphicsQuality) {
    use playlibre_engine::view::GraphicsQuality;
    theme::label_caps(ui, "Graphics");
    ui.add_space(4.0);
    let mut pick = None;
    ui.horizontal(|ui| {
        if ui.selectable_label(quality.auto, t("Auto")).clicked() {
            pick = Some((!quality.auto, quality.level));
        }
        ui.add_space(6.0);
        let bar = egui::vec2(14.0, 22.0);
        for level in 1..=GraphicsQuality::MAX {
            let (rect, response) = ui.allocate_exact_size(bar, egui::Sense::click());
            let on = level <= quality.level;
            let colour = match (on, quality.auto, theme::dark()) {
                (true, false, true) => theme::CORE_TEXT,
                (true, true, true) => theme::CORE_MUTED,
                (false, _, true) => Color32::from_rgb(78, 80, 82),
                (true, false, false) => theme::ACCENT,
                (true, true, false) => theme::MUTED,
                (false, _, false) => theme::LINE,
            };
            let height = bar.y * (0.4 + 0.6 * f32::from(level) / f32::from(GraphicsQuality::MAX));
            let fill =
                egui::Rect::from_min_max(egui::pos2(rect.left() + 2.0, rect.bottom() - height), rect.max);
            ui.painter().rect_filled(fill, 2.0, colour);
            if response.on_hover_text(level.to_string()).clicked() {
                pick = Some((false, level));
            }
        }
    });
    if let Some((auto, level)) = pick {
        quality.set(auto, level);
        crate::save_graphics(auto, level);
    }
    if let Some(mut on) = crate::vsync_choice() {
        ui.add_space(4.0);
        if ui
            .checkbox(&mut on, t("VSync"))
            .on_hover_text(t(
                "Waits for the screen's refresh: no tearing, but no more frames a second than the screen shows.",
            ))
            .changed()
        {
            crate::save_vsync(on);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Sent {
    #[default]
    No,
    Busy,
    Yes,
    Failed(String),
}

pub type Sending = std::sync::Arc<std::sync::Mutex<Sent>>;

pub fn send_button(ui: &mut egui::Ui, sending: &Sending) -> bool {
    let state = sending.lock().unwrap().clone();
    match state {
        Sent::Busy => {
            ui.add_enabled(false, egui::Button::new(t("Sending…")));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            false
        }
        Sent::Yes => {
            ui.label(egui::RichText::new(t("Sent")).color(theme::MUTED));
            false
        }
        Sent::No | Sent::Failed(_) => {
            let clicked = ui.button(t("Send report")).clicked();
            if let Sent::Failed(why) = &state {
                ui.colored_label(theme::RED, why);
            }
            if clicked {
                *sending.lock().unwrap() = Sent::Busy;
            }
            clicked
        }
    }
}

pub use playlibre_engine::colour_filter::ColourBlindness;

pub const SCALES: [f32; 5] = [0.8, 0.9, 1.0, 1.25, 1.5];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Access {
    pub colours: ColourBlindness,
    pub captions: bool,
    pub scale: f32,
    pub dark: bool,
}

impl Default for Access {
    fn default() -> Self {
        Self { colours: ColourBlindness::None, captions: false, scale: 1.0, dark: false }
    }
}

impl Access {
    pub fn to_text(self) -> String {
        format!(
            "colours={}\ncaptions={}\nscale={}\ndark={}\n",
            self.colours.key(),
            self.captions,
            self.scale,
            self.dark
        )
    }

    pub fn from_text(text: &str) -> Self {
        let mut access = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            match key.trim() {
                "colours" => access.colours = ColourBlindness::from_key(value),
                "captions" => access.captions = value == "true",
                "dark" => access.dark = value == "true",
                "scale" => {
                    if let Ok(n) = value.parse::<f32>()
                        && n.is_finite()
                    {
                        access.scale = n.clamp(SCALES[0], SCALES[SCALES.len() - 1]);
                    }
                }
                _ => {}
            }
        }
        access
    }
}

pub fn volume_slider(ui: &mut egui::Ui) {
    use playlibre_engine::sounds;
    theme::label_caps(ui, "Volume");
    ui.add_space(4.0);
    let mut percent = (sounds::volume() * 100.0).round();
    let response = ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).step_by(1.0).suffix("%"));
    if response.changed() {
        sounds::set_volume(percent / 100.0);
    }
    if response.drag_stopped() || (response.changed() && !response.dragged()) {
        crate::save_volume(sounds::volume());
    }
}

pub fn access_picker(ui: &mut egui::Ui, scale: bool) {
    let mut access = crate::access();
    let was = access;
    theme::label_caps(ui, "Accessibility");
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Colour filter"));
        for mode in ColourBlindness::ALL {
            if ui.selectable_label(access.colours == mode, t(mode.name())).clicked() {
                access.colours = mode;
            }
        }
    });
    if scale {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("UI scale"));
            for n in SCALES {
                if ui
                    .selectable_label((access.scale - n).abs() < 0.01, format!("{}%", (n * 100.0).round()))
                    .clicked()
                {
                    access.scale = n;
                }
            }
        });
    }
    ui.checkbox(&mut access.captions, t("Captions"));
    ui.checkbox(&mut access.dark, t("Dark mode"));
    if access != was {
        crate::save_access(access);
    }
}

pub fn apply_access(
    colours: Option<bevy::prelude::ResMut<ColourBlindness>>,
    captions: Option<bevy::prelude::ResMut<playlibre_engine::sounds::Captions>>,
    mut contexts: bevy::prelude::Query<
        &mut bevy_egui::EguiContext,
        bevy::prelude::With<bevy_egui::PrimaryEguiContext>,
    >,
) {
    let access = crate::access();
    theme::set_dark(access.dark);
    if let Some(mut colours) = colours
        && *colours != access.colours
    {
        *colours = access.colours;
    }
    if let Some(mut captions) = captions
        && captions.on != access.captions
    {
        captions.on = access.captions;
    }
    for mut ctx in &mut contexts {
        let ctx = ctx.get_mut();
        if (ctx.zoom_factor() - access.scale).abs() > 0.001 {
            ctx.set_zoom_factor(access.scale);
        }
    }
}

/// The sounds being heard, as text along the bottom of `view`.
pub fn captions(ctx: &egui::Context, view: egui::Rect, captions: &playlibre_engine::sounds::Captions) {
    if captions.lines.is_empty() {
        return;
    }
    egui::Area::new("captions".into())
        .order(egui::Order::Foreground)
        .interactable(false)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(egui::pos2(view.center().x, view.bottom() - 96.0))
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                for line in &captions.lines {
                    let fade = (1.0 - (line.age - 2.5).max(0.0) * 2.0).clamp(0.0, 1.0);
                    let text = match line.side {
                        Some(x) if x < -0.35 => format!("\u{2190} {}", line.text),
                        Some(x) if x > 0.35 => format!("{} \u{2192}", line.text),
                        _ => line.text.clone(),
                    };
                    egui::Frame::new()
                        .fill(Color32::from_black_alpha((180.0 * fade) as u8))
                        .corner_radius(4)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(text)
                                    .size(16.0)
                                    .color(Color32::WHITE.gamma_multiply(fade)),
                            );
                        });
                    ui.add_space(2.0);
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_kept_as_text() {
        let access = Access { colours: ColourBlindness::Tritanopia, captions: true, scale: 1.25, dark: true };
        assert_eq!(Access::from_text(&access.to_text()), access);
        assert_eq!(Access::from_text("scale=9\njunk"), Access { scale: 1.5, ..Access::default() });
        assert_eq!(Access::from_text(""), Access::default());
    }

    #[test]
    fn players_are_listed_by_team_then_best_first() {
        let red = Some(InstanceId::from_bits(7));
        let row = |name: &str, score: &str, team| {
            (name.to_owned(), vec![("Wins".to_owned(), score.to_owned())], team)
        };
        let mut rows =
            vec![row("bo", "3", None), row("Ana", "3", None), row("Cy", "9", None), row("Di", "1", red)];
        let team_order = |t: Option<InstanceId>| if t == red { 0 } else { 1 };
        let first = |stats: &[(String, String)]| stats[0].1.parse::<f64>().unwrap();
        sort_rows(&mut rows, team_order, first);
        let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(names, ["Di", "Cy", "Ana", "bo"]);
    }

    #[test]
    fn player_list_follows_changes() {
        let mut tree = InstanceTree::new();
        let players = tree.service(ClassKind::Players).unwrap();
        let add = |tree: &mut InstanceTree, class, name: &str, parent| {
            let id = tree.create(class, name).unwrap();
            tree.set_parent(id, Some(parent)).unwrap();
            id
        };
        let ana = add(&mut tree, ClassKind::Player, "Ana", players);
        let stats = add(&mut tree, ClassKind::Folder, "leaderstats", ana);
        let wins = add(&mut tree, ClassKind::IntValue, "Wins", stats);
        let first = player_rows(&tree);
        assert!(std::rc::Rc::ptr_eq(&first, &player_rows(&tree)));
        tree.set(wins, Property::NumberValue, playlibre_instance::PropertyValue::Number(4.0)).unwrap();
        assert_eq!(player_rows(&tree).0[0].1, [("Wins".to_owned(), "4".to_owned())]);
        add(&mut tree, ClassKind::Player, "Bo", players);
        assert_eq!(player_rows(&tree).0.len(), 2);
    }
}
