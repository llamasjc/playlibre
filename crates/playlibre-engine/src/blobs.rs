//! Round shadows under characters, drawn instead of their shadows in the
//! sun's map at the lower levels in a browser or on a slow card.

use bevy::asset::RenderAssetUsages;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property};

use crate::view::{CameraRig, EngineState, GraphicsQuality, PartEntities, ShadowTwin};

const REACH: f32 = 120.0;
const MOST: usize = 32;
const WIDTH: f32 = 3.6;
const DROP: f32 = 12.0;
const LIFT: f32 = 0.04;
const DARK: f32 = 0.5;
const LOOK_AGAIN: u32 = 15;

/// Kept out of the sun's shadow map: its character has a round shadow.
#[derive(Component)]
pub(crate) struct Blobbed;

#[derive(Component)]
struct Blob;

#[derive(Resource, Default)]
struct Blobs {
    bodies: Vec<(InstanceId, InstanceId)>,
    marked: Vec<Entity>,
    shown: Vec<Entity>,
    look: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
    frames: u32,
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Blobs>()
        .add_systems(PostUpdate, blobs.before(bevy::transform::TransformSystems::Propagate));
}

fn picture() -> Image {
    const SIZE: u32 = 64;
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let at = |v: u32| (v as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
            let r = (at(x).powi(2) + at(y).powi(2)).min(1.0);
            let a = (1.0 - r).powf(1.5) * DARK;
            data.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
    Image::new(
        Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn bodies(tree: &InstanceTree) -> Vec<(InstanceId, InstanceId)> {
    tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid)
        .into_iter()
        .filter_map(|h| {
            let model = tree.parent(h).ok().flatten().filter(|m| tree.class(*m) == Ok(ClassKind::Model))?;
            let root = tree
                .find_first_child(model, "HumanoidRootPart")
                .ok()
                .flatten()
                .or_else(|| tree.get_ref(model, Property::PrimaryPart))
                .filter(|p| tree.class(*p).is_ok_and(|c| c.is_physical()))?;
            Some((model, root))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn blobs(
    engine: NonSend<EngineState>,
    quality: Option<Res<GraphicsQuality>>,
    entities: Res<PartEntities>,
    twins: Query<&ShadowTwin>,
    cameras: Query<&GlobalTransform, With<CameraRig>>,
    mut placed: Query<(&mut Transform, &mut Visibility), With<Blob>>,
    mut state: ResMut<Blobs>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    let state = &mut *state;
    let on = quality.is_some_and(|q| q.blob_shadows()) && engine.is_playing();
    if !on {
        for e in state.marked.drain(..) {
            if let Ok(mut e) = commands.get_entity(e) {
                e.try_remove::<Blobbed>();
            }
        }
        for e in state.shown.drain(..) {
            if let Ok(mut e) = commands.get_entity(e) {
                e.try_despawn();
            }
        }
        state.bodies.clear();
        state.frames = 0;
        return;
    }
    let tree = engine.tree.borrow();
    let eye = cameras.iter().next().map(|t| t.translation());
    if state.frames % LOOK_AGAIN == 0 {
        state.bodies = bodies(&tree);
        if let Some(eye) = eye {
            let away = |root: InstanceId| {
                tree.get_vec3(root, Property::Position)
                    .map_or(f32::INFINITY, |p| Vec3::new(p.x, p.y, p.z).distance_squared(eye))
            };
            state.bodies.sort_by(|a, b| away(a.1).total_cmp(&away(b.1)));
        }
        state.bodies.truncate(MOST);
        let mut wanted = Vec::new();
        for (model, _) in &state.bodies {
            for part in tree.descendants(*model).unwrap_or_default() {
                if !tree.class(part).is_ok_and(|c| c.is_physical()) {
                    continue;
                }
                let Some(&e) = entities.0.get(&part) else { continue };
                wanted.push(e);
                if let Ok(twin) = twins.get(e) {
                    wanted.push(twin.0);
                }
            }
        }
        wanted.sort_unstable();
        for e in &state.marked {
            if wanted.binary_search(e).is_err()
                && let Ok(mut e) = commands.get_entity(*e)
            {
                e.try_remove::<Blobbed>();
            }
        }
        for e in &wanted {
            if state.marked.binary_search(e).is_err() {
                commands.entity(*e).try_insert(Blobbed);
            }
        }
        state.marked = wanted;
    }
    state.frames = state.frames.wrapping_add(1);
    let (mesh, material) = state
        .look
        .get_or_insert_with(|| {
            let mesh = meshes.add(Plane3d::new(Vec3::Y, Vec2::splat(0.5)).mesh());
            let material = materials.add(StandardMaterial {
                base_color: Color::WHITE,
                base_color_texture: Some(images.add(picture())),
                unlit: true,
                alpha_mode: AlphaMode::Blend,
                perceptual_roughness: 1.0,
                ..default()
            });
            (mesh, material)
        })
        .clone();
    let mut n = 0;
    for &(model, root) in &state.bodies {
        let (Some(p), Some(size)) =
            (tree.get_vec3(root, Property::Position), tree.get_vec3(root, Property::Size))
        else {
            continue;
        };
        let at = Vec3::new(p.x, p.y, p.z);
        if eye.is_some_and(|e| e.distance(at) > REACH) {
            continue;
        }
        let from = playlibre_instance::Vec3::new(p.x, p.y - size.y * 0.5, p.z);
        let down = playlibre_instance::Vec3::new(0.0, -DROP, 0.0);
        let keep = |part: InstanceId| {
            !tree.is_descendant_of(part, model).unwrap_or(true)
                && tree.get_number(part, Property::Transparency).unwrap_or(0.0) < 1.0
        };
        let Some(hit) = playlibre_instance::geometry::raycast(&tree, from, down, keep) else { continue };
        let normal = Vec3::new(hit.normal.x, hit.normal.y, hit.normal.z).normalize_or(Vec3::Y);
        if normal.y < 0.3 {
            continue;
        }
        let width = WIDTH * size.x.max(size.z).clamp(1.0, 4.0) / 2.0 * (1.0 - 0.6 * hit.distance / DROP);
        let place = Transform {
            translation: Vec3::new(hit.position.x, hit.position.y, hit.position.z) + normal * LIFT,
            rotation: Quat::from_rotation_arc(Vec3::Y, normal),
            scale: Vec3::splat(width),
        };
        if let Some(&e) = state.shown.get(n) {
            if let Ok((mut t, mut v)) = placed.get_mut(e) {
                t.set_if_neq(place);
                v.set_if_neq(Visibility::Inherited);
            }
        } else {
            let e = commands
                .spawn((
                    Blob,
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    place,
                    NotShadowCaster,
                    NotShadowReceiver,
                ))
                .id();
            state.shown.push(e);
        }
        n += 1;
    }
    for &e in &state.shown[n..] {
        if let Ok((_, mut v)) = placed.get_mut(e) {
            v.set_if_neq(Visibility::Hidden);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shadow_fades_out_to_its_edge() {
        let image = picture();
        let data = image.data.unwrap();
        let alpha = |x: usize, y: usize| data[(y * 64 + x) * 4 + 3];
        assert!(alpha(32, 32) > 100);
        assert!(alpha(48, 32) < alpha(40, 32));
        assert_eq!(alpha(0, 0), 0);
    }
}
