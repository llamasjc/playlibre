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
    zoom: f32,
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

#[derive(Resource, Default)]
struct Kept(Vec<(Entity, Vec<egui::ClippedPrimitive>)>);

pub fn add(app: &mut App) {
    app.init_resource::<Kept>()
        .add_systems(PostUpdate, begin.before(EguiPostUpdateSet::EndPass))
        .add_systems(Last, keep)
        .add_systems(Between, put_back);
}

fn begin(motion: Res<Motion>) {
    with_marks(|m| {
        m.on = motion.is_on();
        m.marks.clear();
        m.clips.clear();
        m.lags.clear();
        if m.on {
            m.lags.extend(motion.lags());
        }
    });
}

fn keep(motion: Res<Motion>, mut kept: ResMut<Kept>, outputs: Query<(Entity, &EguiRenderOutput)>) {
    kept.0.clear();
    if motion.is_on() {
        kept.0.extend(outputs.iter().map(|(e, o)| (e, o.paint_jobs.clone())));
    }
}

/// How far from where it is `part` is drawn this frame.
pub fn lag(part: InstanceId) -> Vec3 {
    with_marks(|m| m.lags.get(&part).copied().unwrap_or_default())
}

fn bits(clip: egui::Rect) -> [u32; 4] {
    [clip.min.x, clip.min.y, clip.max.x, clip.max.y].map(f32::to_bits)
}

/// Runs `draw`, which draws something at `drawn` that hangs at `world` over
/// `part`, so that it follows that place in the frames between.
///
/// Its shapes are told from the rest by their clip rectangles, made
/// bigger by less than a hundredth of a pixel.
pub fn hanging<R>(
    ui: &egui::Ui,
    part: Option<InstanceId>,
    world: Vec3,
    drawn: egui::Pos2,
    draw: impl FnOnce() -> R,
) -> R {
    if !with_marks(|m| m.on) {
        return draw();
    }
    let (ctx, layer) = (ui.ctx(), ui.layer_id());
    let next = || ctx.graphics(|g| g.get(layer).map_or(0, |list| list.next_idx().0));
    let start = next();
    let out = draw();
    let end = next();
    with_marks(|m| {
        let index = m.marks.len();
        m.marks.push(Mark { part, world, drawn, zoom: ctx.zoom_factor(), area: ui.max_rect() });
        ctx.graphics_mut(|g| {
            let Some(list) = g.get_mut(layer) else { return };
            for i in start..end {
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
    out
}

fn put_back(
    kept: Res<Kept>,
    motion: Res<Motion>,
    cameras: Query<(&Camera, &Transform), With<CameraRig>>,
    mut outputs: Query<&mut EguiRenderOutput>,
) {
    let Some((camera, at)) = cameras.iter().next() else { return };
    let at = GlobalTransform::from(*at);
    with_marks(|m| {
        let lags: HashMap<InstanceId, Vec3> =
            if m.marks.is_empty() { HashMap::new() } else { motion.lags().collect() };
        let moves: Vec<Option<egui::Vec2>> = m
            .marks
            .iter()
            .map(|mark| {
                let lag = mark.part.and_then(|p| lags.get(&p)).copied().unwrap_or_default();
                let p = camera.world_to_viewport(&at, mark.world + lag).ok()? / mark.zoom;
                Some(egui::pos2(p.x, p.y) - mark.drawn)
            })
            .collect();
        for (entity, jobs) in &kept.0 {
            let Ok(mut output) = outputs.get_mut(*entity) else { continue };
            output.paint_jobs = jobs
                .iter()
                .filter_map(|job| {
                    let Some(index) = m.clips.get(&bits(job.clip_rect)) else { return Some(job.clone()) };
                    let by = moves[*index]?;
                    let mut job = job.clone();
                    let area = m.marks[*index].area;
                    if !job.clip_rect.contains_rect(area.shrink(0.5)) {
                        job.clip_rect = job.clip_rect.translate(by).intersect(area);
                    }
                    if let egui::epaint::Primitive::Mesh(mesh) = &mut job.primitive {
                        mesh.translate(by);
                    }
                    Some(job)
                })
                .collect();
        }
    });
}
