//! The GUI in the frames drawn between game frames (see
//! [`playlibre_engine::between`]): what the last game frame drew, with what
//! hangs over things in the world moved along with them.

use std::collections::HashMap;
use std::sync::Mutex;

use bevy::prelude::*;
use bevy_egui::{EguiPostUpdateSet, EguiRenderOutput, egui};
use playlibre_engine::between::{Between, Motion};
use playlibre_engine::view::CameraRig;
use playlibre_instance::InstanceId;

/// Something drawn over a place in the world.
struct Mark {
    part: Option<InstanceId>,
    /// Where it hangs, going by where `part` really is.
    world: Vec3,
    drawn: egui::Pos2,
    /// What of it lands on a whole pixel.
    corner: egui::Pos2,
    zoom: f32,
    pixels_per_point: f32,
    area: egui::Rect,
}

#[derive(Default)]
struct Marks {
    on: bool,
    lags: HashMap<InstanceId, Vec3>,
    marks: Vec<Mark>,
    /// Which mark's shapes have a clip rectangle, by its bits.
    clips: HashMap<[u32; 4], usize>,
}

static MARKS: Mutex<Option<Marks>> = Mutex::new(None);

fn with_marks<R>(f: impl FnOnce(&mut Marks) -> R) -> R {
    f(MARKS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// The batches of each screen that hang over something, and by which mark.
#[derive(Resource, Default)]
struct Kept(Vec<(Entity, Vec<(usize, usize)>)>);

pub fn add(app: &mut App) {
    app.init_resource::<Kept>()
        .add_systems(PostUpdate, begin.before(EguiPostUpdateSet::EndPass))
        .add_systems(Last, keep)
        .add_systems(Between, put_back);
    #[cfg(not(target_arch = "wasm32"))]
    app.add_systems(playlibre_engine::overlap::Turned, put_back_turned);
}

fn begin(motion: Res<Motion>) {
    with_marks(|m| {
        m.on = motion.is_on() || motion.turns_late();
        m.marks.clear();
        m.clips.clear();
        m.lags.clear();
        if motion.is_on() {
            m.lags.extend(motion.lags());
        }
    });
}

fn keep(mut kept: ResMut<Kept>, outputs: Query<(Entity, &EguiRenderOutput)>) {
    kept.0.clear();
    if !wanted() {
        return;
    }
    with_marks(|m| {
        if m.clips.is_empty() {
            return;
        }
        kept.0.extend(outputs.iter().map(|(entity, output)| {
            let marked = output
                .paint_jobs
                .iter()
                .enumerate()
                .filter_map(|(i, job)| Some((i, *m.clips.get(&bits(job.clip_rect))?)));
            (entity, marked.collect())
        }));
    });
}

/// How far from where it is `part` is drawn this frame.
pub fn lag(part: InstanceId) -> Vec3 {
    with_marks(|m| m.lags.get(&part).copied().unwrap_or_default())
}

fn bits(clip: egui::Rect) -> [u32; 4] {
    [clip.min.x, clip.min.y, clip.max.x, clip.max.y].map(f32::to_bits)
}

pub fn whole_pixels(at: egui::Pos2, pixels_per_point: f32) -> egui::Pos2 {
    (at * pixels_per_point).round() / pixels_per_point
}

/// Runs `draw`, which draws something at `drawn` that hangs at `world` over
/// `part`, so that it follows that place in the frames between. `corner` of
/// it stays on whole pixels.
///
/// Its shapes are told from the rest by their clip rectangles, made
/// bigger by less than a hundredth of a pixel.
pub fn hanging<R>(
    ui: &egui::Ui,
    part: Option<InstanceId>,
    world: Vec3,
    drawn: egui::Pos2,
    corner: egui::Pos2,
    draw: impl FnOnce() -> R,
) -> R {
    if !wanted() {
        return draw();
    }
    let next = || ui.ctx().graphics(|g| g.get(ui.layer_id()).map_or(0, |list| list.next_idx().0));
    let start = next();
    let out = draw();
    mark(ui, start..next(), part, world, drawn, corner);
    out
}

/// Whether [`mark`] is of use in this frame.
pub fn wanted() -> bool {
    with_marks(|m| m.on)
}

/// As [`hanging`], for `shapes` that were drawn already.
pub fn mark(
    ui: &egui::Ui,
    shapes: std::ops::Range<usize>,
    part: Option<InstanceId>,
    world: Vec3,
    drawn: egui::Pos2,
    corner: egui::Pos2,
) {
    let (ctx, layer) = (ui.ctx(), ui.layer_id());
    with_marks(|m| {
        let index = m.marks.len();
        m.marks.push(Mark {
            part,
            world,
            drawn,
            corner,
            zoom: ctx.zoom_factor(),
            pixels_per_point: ctx.pixels_per_point(),
            area: ui.max_rect(),
        });
        ctx.graphics_mut(|g| {
            let Some(list) = g.get_mut(layer) else { return };
            for i in shapes {
                list.mutate_shape(egui::layers::ShapeIdx(i), |shape| {
                    let edge = &mut shape.clip_rect.max.y;
                    if edge.is_finite() && *edge > 1.0 {
                        *edge = f32::from_bits(edge.to_bits() + index as u32 + 1);
                        m.clips.insert(bits(shape.clip_rect), index);
                    }
                });
            }
        });
    });
}

fn put_back(
    kept: Res<Kept>,
    motion: Res<Motion>,
    cameras: Query<(&Camera, &Transform), With<CameraRig>>,
    outputs: Query<&mut EguiRenderOutput>,
) {
    let Some((camera, at)) = cameras.iter().next() else { return };
    let lags = motion.lags().collect();
    hang(&kept, &lags, camera, &GlobalTransform::from(*at), outputs);
}

#[cfg(not(target_arch = "wasm32"))]
fn put_back_turned(
    kept: Res<Kept>,
    cameras: Query<(&Camera, &GlobalTransform), With<CameraRig>>,
    outputs: Query<&mut EguiRenderOutput>,
) {
    let Some((camera, at)) = cameras.iter().next() else { return };
    hang(&kept, &HashMap::new(), camera, at, outputs);
}

fn hang(
    kept: &Kept,
    lags: &HashMap<InstanceId, Vec3>,
    camera: &Camera,
    at: &GlobalTransform,
    mut outputs: Query<&mut EguiRenderOutput>,
) {
    if kept.0.iter().all(|(_, marked)| marked.is_empty()) {
        return;
    }
    with_marks(|m| {
        let moves: Vec<Option<egui::Vec2>> = m
            .marks
            .iter()
            .map(|mark| {
                let lag = mark.part.and_then(|p| lags.get(&p)).copied().unwrap_or_default();
                let p = camera.world_to_viewport(at, mark.world + lag).ok()? / mark.zoom;
                let whole = |at| whole_pixels(at, mark.pixels_per_point);
                let to = mark.corner + (egui::pos2(p.x, p.y) - mark.drawn);
                Some(whole(to) - whole(mark.corner))
            })
            .collect();
        for (entity, marked) in &kept.0 {
            let Ok(mut output) = outputs.get_mut(*entity) else { continue };
            let EguiRenderOutput { paint_jobs, moved, .. } = &mut *output;
            moved.clear();
            moved.extend(marked.iter().map(|&(i, mark)| {
                let to = moves[mark].map(|by| {
                    let (clip, area) = (paint_jobs[i].clip_rect, m.marks[mark].area);
                    let whole = clip.contains_rect(area.shrink(0.5));
                    (by, if whole { clip } else { clip.translate(by).intersect(area) })
                });
                (i, to)
            }));
        }
    });
}
