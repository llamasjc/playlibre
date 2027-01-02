use bevy::camera::visibility::VisibilityRange;
use bevy::prelude::*;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree};

use crate::view::{CameraRig, EngineState, GraphicsQuality, PartEntities};

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;

const BODY: f32 = 5.0;
const GONE: f32 = 24.0;
const FADE: f32 = 0.8;
const LOOK_EVERY: u32 = 30;

#[derive(Resource, Default)]
pub(crate) struct Worn {
    made: Option<(usize, u64)>,
    parts: Vec<InstanceId>,
    ranged: FastMap<Entity, u32>,
    frame: u32,
}

pub(crate) fn worn_parts(tree: &InstanceTree) -> Vec<InstanceId> {
    let mut out = Vec::new();
    let mut seen = bevy::platform::collections::HashSet::<InstanceId>::default();
    for humanoid in tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid) {
        let Some(model) = tree.parent(humanoid).ok().flatten() else { continue };
        if !seen.insert(model) {
            continue;
        }
        if let Some((_, limbs)) = crate::character::find_rig(tree, model) {
            out.extend([limbs.left_eye, limbs.right_eye]);
        }
        for &child in tree.children(model).unwrap_or(&[]) {
            if tree.class(child) == Ok(ClassKind::Accessory) {
                let mut parts = Vec::new();
                tree.descendants_of_class_into(child, ClassKind::Part, &mut parts);
                out.extend(parts);
            }
        }
    }
    out
}

pub(crate) fn gone_at(scale: f32) -> f32 {
    BODY * crate::view::REFERENCE_PIXELS / (GONE * scale.max(0.01))
}

pub(crate) fn fade_worn(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut worn: ResMut<Worn>,
    mut commands: Commands,
    cameras: Query<(&Camera, &Projection), With<CameraRig>>,
    quality: Option<Res<GraphicsQuality>>,
) {
    let worn = &mut *worn;
    let scale = quality.as_deref().filter(|q| q.lean() && engine.is_playing()).and_then(|q| {
        let (camera, lens) = cameras.iter().next()?;
        Some(crate::view::detail_scale(camera, lens, Some(q)))
    });
    let Some(scale) = scale else {
        for (e, _) in worn.ranged.drain() {
            if let Ok(mut c) = commands.get_entity(e) {
                c.try_remove::<VisibilityRange>();
            }
        }
        worn.made = None;
        worn.parts.clear();
        return;
    };
    worn.frame = worn.frame.wrapping_add(1);
    let tree = engine.tree.borrow();
    let made = Some((std::ptr::from_ref(&*tree) as usize, tree.workspace_structure()));
    if worn.made != made && (worn.made.is_none() || worn.frame.is_multiple_of(LOOK_EVERY)) {
        worn.made = made;
        worn.parts = worn_parts(&tree);
        let now: bevy::platform::collections::HashSet<Entity> =
            worn.parts.iter().filter_map(|id| entities.0.get(id).copied()).collect();
        worn.ranged.retain(|e, _| {
            let keep = now.contains(e);
            if !keep && let Ok(mut c) = commands.get_entity(*e) {
                c.try_remove::<VisibilityRange>();
            }
            keep
        });
    }
    let end = gone_at(scale);
    let key = end.round() as u32;
    let range = VisibilityRange { start_margin: 0.0..0.0, end_margin: end * FADE..end, use_aabb: false };
    for id in &worn.parts {
        let Some(&e) = entities.0.get(id) else { continue };
        if worn.ranged.get(&e) != Some(&key) {
            worn.ranged.insert(e, key);
            if let Ok(mut c) = commands.get_entity(e) {
                c.try_insert(range.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_is_far_off() {
        assert!((gone_at(1.0) - 160.7).abs() < 0.5);
        assert!(gone_at(2.0) * FADE > 60.0);
    }
}
