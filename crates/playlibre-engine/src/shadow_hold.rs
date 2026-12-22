use std::collections::HashMap;

use bevy::light::cascade::Cascade;
use bevy::light::{CascadeShadowConfig, Cascades, DirectionalLight, SimulationLightSystems};
use bevy::pbr::{LightEntity, ViewLightEntities, ViewShadowBindings};
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::TextureId;
use bevy::render::view::{ExtractedView, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderSystems};

use crate::between::{Between, Motion};
use crate::view::CameraRig;

const LONGEST: f32 = 0.01;
const SPEED: f32 = 32.0;
const HALF_BIAS: f32 = 3.0;
const EDGE: f32 = 8.0;
const DEEPER: f32 = 0.05;

pub(crate) struct ShadowHoldPlugin;

impl Plugin for ShadowHoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Kept>()
            .init_resource::<Held>()
            .init_resource::<Motion>()
            .add_systems(
                PostUpdate,
                hold.after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            )
            .add_systems(Between, hold.after(bevy::light::cascade::build_directional_light_cascades));
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        app.add_plugins(ExtractResourcePlugin::<Kept>::default());
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        render.add_systems(Render, skip.in_set(RenderSystems::PrepareResources));
    }
}

#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
struct Kept(Vec<(Entity, Entity, u32)>);

struct Drawn {
    cascade: Cascade,
    age: f32,
}

type Holds = HashMap<(Entity, Entity), Vec<Drawn>>;

#[derive(Resource, Default)]
struct Held {
    maps: Holds,
    /// Seconds since the game frame that the maps have aged by.
    aged: f32,
}

fn longest(texel: f32) -> f32 {
    (HALF_BIAS * texel / SPEED).min(LONGEST)
}

fn deepened(mut cascade: Cascade) -> Cascade {
    let r = cascade.clip_from_cascade.z_axis.z;
    if !r.is_finite() || r <= 0.0 {
        return cascade;
    }
    let pad = DEEPER / r;
    let share = 1.0 / (1.0 + 2.0 * DEEPER);
    let shift = 1.0 - share - r * share * pad;
    let clip = &mut cascade.clip_from_world;
    for column in [&mut clip.x_axis, &mut clip.y_axis, &mut clip.z_axis, &mut clip.w_axis] {
        column.z *= share;
    }
    clip.w_axis.z += shift;
    cascade.clip_from_cascade.z_axis.z = r * share;
    cascade.world_from_cascade.w_axis += cascade.world_from_cascade.z_axis * pad;
    cascade
}

fn covers(kept: &Cascade, new: &Cascade, corners: &[Vec3]) -> bool {
    let (a, b) = (&kept.world_from_cascade, &new.world_from_cascade);
    if kept.texel_size != new.texel_size || a.x_axis != b.x_axis || a.z_axis != b.z_axis {
        return false;
    }
    let edge = 1.0 - EDGE * kept.texel_size * kept.clip_from_cascade.x_axis.x;
    corners.iter().all(|c| {
        let p = kept.clip_from_world.transform_point3(*c);
        p.x.abs() <= edge && p.y.abs() <= edge && (0.0..=1.0).contains(&p.z)
    })
}

fn hold(
    time: Res<Time<Real>>,
    cameras: Query<(Entity, &GlobalTransform, &Projection, &Camera), With<CameraRig>>,
    mut lights: Query<(Entity, &DirectionalLight, &CascadeShadowConfig, &mut Cascades)>,
    mut held: ResMut<Held>,
    mut kept: ResMut<Kept>,
    motion: Res<Motion>,
) {
    kept.0.clear();
    let mut before = std::mem::take(&mut held.maps);
    let aged = std::mem::replace(&mut held.aged, motion.since());
    let step = if motion.since() > 0.0 { motion.since() - aged } else { (time.delta_secs() - aged).max(0.0) };
    for (light, sun, config, mut cascades) in &mut lights {
        if !sun.shadow_maps_enabled {
            continue;
        }
        for (view, place, projection, camera) in &cameras {
            if !camera.is_active {
                continue;
            }
            let Some(wanted) = cascades.cascades.get_mut(&view) else { continue };
            let mut old = before.remove(&(light, view)).unwrap_or_default();
            for d in &mut old {
                d.age += step;
            }
            let same = old.len() == wanted.len();
            let world = place.to_matrix();
            let overlap = 1.0 - config.overlap_proportion;
            let fits: Vec<bool> = wanted
                .iter()
                .enumerate()
                .map(|(i, new)| {
                    let near = if i == 0 { config.minimum_distance } else { overlap * config.bounds[i - 1] };
                    let corners = projection
                        .get_frustum_corners(-near, -config.bounds[i])
                        .map(|c| world.transform_point3(c.into()));
                    same && old[i].age < 1.5 * longest(new.texel_size)
                        && covers(&old[i].cascade, new, &corners)
                })
                .collect();
            let next = if fits.iter().all(|f| *f) {
                (0..wanted.len())
                    .map(|i| (i, old[i].age / longest(wanted[i].texel_size).max(1e-6)))
                    .filter(|(_, late)| *late >= 1.0)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            } else {
                None
            };
            let mut now = Vec::with_capacity(wanted.len());
            let mut old = old.into_iter();
            for (i, cascade) in wanted.iter_mut().enumerate() {
                let was = old.next();
                match was {
                    Some(was) if fits[i] && next != Some(i) => {
                        *cascade = was.cascade.clone();
                        kept.0.push((light, view, i as u32));
                        now.push(was);
                    }
                    _ => {
                        *cascade = deepened(cascade.clone());
                        now.push(Drawn { cascade: cascade.clone(), age: 0.0 });
                    }
                }
            }
            held.maps.insert((light, view), now);
        }
    }
}

fn skip(
    kept: Res<Kept>,
    mut views: Query<(&mut ViewLightEntities, &ViewShadowBindings)>,
    lights: Query<&ExtractedView, With<LightEntity>>,
    mut drawn: Local<HashMap<RetainedViewEntity, TextureId>>,
) {
    let mut before = std::mem::take(&mut *drawn);
    for (mut cascades, maps) in &mut views {
        let map = maps.directional_light_depth_texture.id();
        cascades.lights.retain(|light| {
            let Ok(view) = lights.get(*light) else { return true };
            let id = view.retained_view_entity;
            let same = before.remove(&id) == Some(map);
            drawn.insert(id, map);
            let keep = id
                .auxiliary_entity
                .is_some_and(|camera| kept.0.contains(&(id.main_entity.id(), camera.id(), id.subview_index)));
            !(same && keep)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cascade(center: Vec3, texel: f32) -> Cascade {
        let turn = Mat4::from_quat(Quat::from_rotation_x(-1.0));
        let world_from_cascade = Mat4::from_translation(center) * turn;
        let size = texel * 2048.0;
        let clip_from_cascade = Mat4::from_cols(
            Vec4::new(2.0 / size, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 / size, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.01, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        );
        Cascade {
            world_from_cascade,
            clip_from_cascade,
            clip_from_world: clip_from_cascade * world_from_cascade.inverse(),
            texel_size: texel,
        }
    }

    #[test]
    fn a_deeper_map_has_the_same_edges_and_more_room() {
        let plain = cascade(Vec3::new(4.0, 30.0, -7.0), 0.1);
        let deep = deepened(plain.clone());
        let whole = deep.clip_from_cascade * deep.world_from_cascade.inverse();
        assert!(whole.abs_diff_eq(deep.clip_from_world, 1e-4));
        for z in [0.0, -50.0, -100.0] {
            let p = plain.world_from_cascade.transform_point3(Vec3::new(20.0, -9.0, z));
            let (a, b) =
                (plain.clip_from_world.transform_point3(p), deep.clip_from_world.transform_point3(p));
            assert!((a.xy() - b.xy()).length() < 1e-5);
            assert!(b.z > 0.04 && b.z < 0.96, "{b}");
        }
    }

    #[test]
    fn a_map_is_kept_only_while_the_view_stays_inside_it() {
        let kept = deepened(cascade(Vec3::ZERO, 0.1));
        let at = |x: f32, z: f32| kept.world_from_cascade.transform_point3(Vec3::new(x, 0.0, z));
        assert!(covers(&kept, &cascade(Vec3::X, 0.1), &[at(0.0, -5.0), at(101.0, -90.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.1), &[at(102.2, -5.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.1), &[at(0.0, -120.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.2), &[at(0.0, -5.0)]));
    }

    #[test]
    fn slow_frames_always_draw_shadows_again() {
        for texel in [0.02, 0.1, 0.5, 2.0] {
            assert!(1.5 * longest(texel) < 1.0 / 60.0);
        }
    }
}
