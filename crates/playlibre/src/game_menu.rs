//! Parts of the menu while playing, shared with the browser version.

use bevy_egui::egui::{self, Color32};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property};

use crate::i18n::t;
use crate::theme;

pub type Row = (String, Vec<(String, String)>, Option<InstanceId>);

pub fn player_rows(tree: &InstanceTree) -> (Vec<Row>, Vec<String>) {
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
            let colour = match (on, quality.auto) {
                (true, false) => theme::ACCENT,
                (true, true) => theme::MUTED,
                _ => theme::LINE,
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
