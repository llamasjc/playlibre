use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::prelude::*;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache};
use bevy::render::renderer::RenderQueue;
use bevy::render::{Render, RenderApp, RenderSystems};
use playlibre_instance::{
    Color3, EnumValue, InstanceId, InstanceTree, Material, PartShape as Shape, Property, PropertyValue,
    Vec3 as V3,
};

const SETTLED: u32 = 10;

static PIPELINES: AtomicUsize = AtomicUsize::new(0);
static UNDRAWN: AtomicUsize = AtomicUsize::new(0);

const LOOKS: [(Material, f64, Shape); 9] = [
    (Material::Plastic, 0.0, Shape::Block),
    (Material::SmoothPlastic, 0.0, Shape::Ball),
    (Material::Neon, 0.0, Shape::Cylinder),
    (Material::Wood, 0.0, Shape::Wedge),
    (Material::Plastic, 0.5, Shape::Block),
    (Material::Glass, 0.0, Shape::Block),
    (Material::Wood, 0.5, Shape::Block),
    (Material::Neon, 0.5, Shape::Block),
    (Material::ForceField, 0.0, Shape::Ball),
];

pub struct WarmPlugin;

impl Plugin for WarmPlugin {
    fn build(&self, _: &mut App) {}

    fn finish(&self, app: &mut App) {
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, count.in_set(RenderSystems::Cleanup));
        }
    }
}

fn count(pipelines: Res<PipelineCache>, queue: Res<RenderQueue>, mut seen: Local<usize>) {
    let built = pipelines.pipelines().filter(|p| matches!(p.state, CachedPipelineState::Ok(_))).count();
    let waiting = pipelines.waiting_pipelines().next().is_some();
    if built != *seen {
        *seen = built;
        UNDRAWN.fetch_add(1, Ordering::Relaxed);
        queue.on_submitted_work_done(|| {
            UNDRAWN.fetch_sub(1, Ordering::Relaxed);
        });
    }
    let waiting = waiting || UNDRAWN.load(Ordering::Relaxed) > 0;
    PIPELINES.store(if waiting { usize::MAX } else { built }, Ordering::Relaxed);
}

pub fn building() -> bool {
    PIPELINES.load(Ordering::Relaxed) == usize::MAX
}

#[derive(Default)]
pub enum Warm {
    #[default]
    Cold,
    Warming {
        parts: Vec<InstanceId>,
        seen: usize,
        still: u32,
    },
    Done,
}

impl Warm {
    pub fn step(&mut self, tree: &mut InstanceTree, eye: Option<&GlobalTransform>) {
        match self {
            Self::Cold => {
                let Some(eye) = eye.filter(|_| PIPELINES.load(Ordering::Relaxed) > 0) else { return };
                let parts = place(tree, eye);
                *self = Self::Warming { parts, seen: PIPELINES.load(Ordering::Relaxed), still: 0 };
            }
            Self::Warming { seen, still, .. } => {
                let now = PIPELINES.load(Ordering::Relaxed);
                if now != *seen || now == usize::MAX {
                    *seen = now;
                    *still = 0;
                } else {
                    *still += 1;
                }
                if *still >= SETTLED {
                    self.end(tree);
                }
            }
            Self::Done => {}
        }
    }

    pub fn end(&mut self, tree: &mut InstanceTree) {
        if let Self::Warming { parts, .. } = self {
            for id in parts.drain(..) {
                let _ = tree.destroy(id);
            }
        }
        *self = Self::Done;
    }

    pub fn done(&self) -> bool {
        matches!(self, Self::Done)
    }
}

fn place(tree: &mut InstanceTree, eye: &GlobalTransform) -> Vec<InstanceId> {
    let ws = tree.workspace();
    let ahead = eye.translation() + eye.forward() * 14.0;
    let side = eye.right();
    let mut parts = Vec::new();
    for (i, (material, transparency, shape)) in LOOKS.into_iter().enumerate() {
        let Ok(id) = tree.create(playlibre_instance::ClassKind::Part, "Warm") else { continue };
        let at = ahead + side * ((i as f32 - 4.0) * 2.5);
        let values = [
            (Property::Position, PropertyValue::Vec3(V3::new(at.x, at.y, at.z))),
            (Property::Size, PropertyValue::Vec3(V3::new(2.0, 2.0, 2.0))),
            (Property::Color, PropertyValue::Color3(Color3::new(0.6, 0.6, 0.6))),
            (Property::Material, PropertyValue::Enum(EnumValue::Material(material))),
            (Property::Shape, PropertyValue::Enum(EnumValue::Shape(shape))),
            (Property::Transparency, PropertyValue::Number(transparency)),
            (Property::Anchored, PropertyValue::Bool(true)),
        ];
        for (property, value) in values {
            let _ = tree.set(id, property, value);
        }
        if tree.set_parent(id, Some(ws)).is_ok() {
            parts.push(id);
        }
    }
    parts
}
