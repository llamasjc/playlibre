use std::collections::HashMap;
use std::sync::Arc;

use bevy::camera::primitives::Aabb;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, block_on, poll_once};

use crate::clothes::Shape;
use crate::view::{DecalMaterial, PartMeshes};

pub const START_SIDE: u32 = if cfg!(any(target_os = "android", target_os = "ios")) { 128 } else { 512 };
pub const MIN_SIDE: u32 = 32;
const LOADS: usize = 2;
const EVERY: f32 = 0.25;

#[derive(Resource)]
pub struct PictureStream {
    pub budget: u64,
    pictures: HashMap<AssetId<Image>, Streamed>,
    since: f32,
}

pub type Make = Arc<dyn Fn(u32) -> Option<(Image, u32)> + Send + Sync>;

enum Source {
    Named(String, ImageSampler),
    Made(Make),
}

struct Streamed {
    source: Source,
    full: u32,
    side: u32,
    bytes: u64,
    want: u32,
    materials: Vec<AssetId<StandardMaterial>>,
    decals: Vec<AssetId<DecalMaterial>>,
    loading: Option<Task<Option<(Image, u32)>>>,
}

impl Default for PictureStream {
    fn default() -> Self {
        let phone = cfg!(any(target_os = "android", target_os = "ios"));
        let budget = if phone {
            128 << 20
        } else if cfg!(target_arch = "wasm32") {
            512 << 20
        } else {
            768 << 20
        };
        Self { budget, pictures: HashMap::new(), since: EVERY }
    }
}

impl PictureStream {
    pub fn add(&mut self, id: AssetId<Image>, name: &str, sampler: ImageSampler, image: &Image, full: u32) {
        self.keep(id, Source::Named(name.to_owned(), sampler), image, full);
    }

    pub fn add_made(&mut self, id: AssetId<Image>, make: Make, image: &Image, full: u32) {
        self.keep(id, Source::Made(make), image, full);
    }

    fn keep(&mut self, id: AssetId<Image>, source: Source, image: &Image, full: u32) {
        let side = image.width().max(image.height()).max(1);
        let bytes = image.data.as_ref().map_or(0, Vec::len) as u64;
        self.pictures.insert(
            id,
            Streamed {
                source,
                full: full.max(side),
                side,
                bytes,
                want: side,
                materials: Vec::new(),
                decals: Vec::new(),
                loading: None,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.pictures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pictures.is_empty()
    }

    pub fn used(&self) -> u64 {
        self.pictures.values().map(|p| p.bytes).sum()
    }

    pub fn side(&self, id: AssetId<Image>) -> Option<u32> {
        self.pictures.get(&id).map(|p| p.side)
    }
}

pub async fn load_start(name: String, sampler: ImageSampler) -> Option<(Image, u32)> {
    crate::pictures::view_picture(name, sampler, START_SIDE).await.map(|(image, full, _)| (image, full))
}

fn level_for(want: f32, full: u32) -> u32 {
    let mut side = full;
    while side / 2 >= MIN_SIDE && (side / 2) as f32 >= want {
        side /= 2;
    }
    side
}

fn bytes_at(bytes: u64, side: u32, at: u32) -> u64 {
    let ratio = f64::from(at) / f64::from(side.max(1));
    (bytes as f64 * ratio * ratio) as u64
}

pub fn fit(sides: &mut [(u32, u32, u64)], budget: u64) {
    let total =
        |s: &[(u32, u32, u64)]| s.iter().map(|&(want, side, bytes)| bytes_at(bytes, side, want)).sum::<u64>();
    while total(sides) > budget {
        let mut lowered = false;
        let top = sides.iter().map(|s| s.0).max().unwrap_or(0);
        for s in sides.iter_mut() {
            if s.0 == top && s.0 / 2 >= MIN_SIDE {
                s.0 /= 2;
                lowered = true;
            }
        }
        if !lowered {
            break;
        }
    }
}

type Users<'a, M> = (&'a MeshMaterial3d<M>, &'a GlobalTransform, Option<&'a Aabb>, &'a InheritedVisibility);

fn pixels_wanted(
    eyes: &[(Vec3, f32)],
    material: &StandardMaterial,
    cut: f32,
    at: &GlobalTransform,
    aabb: Option<&Aabb>,
) -> f32 {
    let (scale, _, centre) = at.to_scale_rotation_translation();
    let (centre, radius) = match aabb {
        Some(b) => (at.transform_point(b.center.into()), (Vec3::from(b.half_extents) * scale).length()),
        None => (centre, scale.length() * 0.5),
    };
    let uv = material.uv_transform.matrix2;
    let tiles = uv.x_axis.length().min(uv.y_axis.length()).max(1e-3) * cut;
    eyes.iter()
        .map(|&(eye, per)| 2.0 * radius * per / (eye.distance(centre) - radius).max(0.1) / tiles)
        .fold(0.0f32, f32::max)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stream_pictures(
    time: Res<Time>,
    mut stream: ResMut<PictureStream>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut decals: ResMut<Assets<DecalMaterial>>,
    cameras: Query<(&Camera, &GlobalTransform, &Projection), crate::view::MainCamera>,
    users: Query<Users<StandardMaterial>>,
    decal_users: Query<(Users<DecalMaterial>, &Mesh3d)>,
    meshes: Option<Res<PartMeshes>>,
) {
    let stream = &mut *stream;
    stream.pictures.retain(|id, _| images.contains(*id));
    for (id, picture) in &mut stream.pictures {
        let Some(task) = picture.loading.as_mut().filter(|t| t.is_finished()) else { continue };
        let done = block_on(poll_once(task)).flatten();
        picture.loading = None;
        let Some((image, _)) = done else { continue };
        picture.side = image.width().max(image.height()).max(1);
        picture.bytes = image.data.as_ref().map_or(0, Vec::len) as u64;
        let _ = images.insert(*id, image);
        for material in &picture.materials {
            if let Some(m) = materials.get_mut(*material) {
                m.into_inner();
            }
        }
        for decal in &picture.decals {
            if let Some(m) = decals.get_mut(*decal) {
                m.into_inner();
            }
        }
    }
    stream.since += time.delta_secs();
    if stream.since < EVERY || stream.pictures.is_empty() {
        return;
    }
    stream.since = 0.0;

    let eyes: Vec<(Vec3, f32)> = cameras
        .iter()
        .filter(|(c, ..)| c.is_active)
        .filter_map(|(camera, at, projection)| {
            let height = camera.physical_viewport_size()?.y as f32;
            let Projection::Perspective(p) = projection else { return None };
            Some((at.translation(), height / (2.0 * (p.fov * 0.5).tan())))
        })
        .collect();
    for picture in stream.pictures.values_mut() {
        picture.want = 0;
        picture.materials.clear();
        picture.decals.clear();
    }
    for (material, at, aabb, visible) in &users {
        let Some(m) = materials.get(&material.0) else { continue };
        let textures = [&m.base_color_texture, &m.normal_map_texture, &m.metallic_roughness_texture];
        let mut pixels = None;
        for texture in textures.into_iter().flatten() {
            let Some(picture) = stream.pictures.get_mut(&texture.id()) else { continue };
            if !picture.materials.contains(&material.0.id()) {
                picture.materials.push(material.0.id());
            }
            if visible.get() {
                let want = *pixels.get_or_insert_with(|| pixels_wanted(&eyes, m, 1.0, at, aabb));
                picture.want = picture.want.max(level_for(want, picture.full));
            }
        }
    }
    let cuts = Shape::ALL.map(Shape::smallest_cut);
    for ((material, at, aabb, visible), mesh) in &decal_users {
        let Some(m) = decals.get(&material.0) else { continue };
        let Some(texture) = &m.base.base_color_texture else { continue };
        let Some(picture) = stream.pictures.get_mut(&texture.id()) else { continue };
        if !picture.decals.contains(&material.0.id()) {
            picture.decals.push(material.0.id());
        }
        if visible.get() {
            let shape = meshes.as_ref().and_then(|m| m.clothes.iter().position(|c| *c == mesh.0));
            let cut = shape.map_or(1.0, |i| cuts[i]);
            let pixels = pixels_wanted(&eyes, &m.base, cut, at, aabb);
            picture.want = picture.want.max(level_for(pixels, picture.full));
        }
    }

    let ids: Vec<AssetId<Image>> = stream.pictures.keys().copied().collect();
    let mut sides: Vec<(u32, u32, u64)> = ids
        .iter()
        .map(|id| {
            let p = &stream.pictures[id];
            (p.want.max(MIN_SIDE.min(p.full)), p.side, p.bytes)
        })
        .collect();
    fit(&mut sides, stream.budget);
    let over = stream.used() > stream.budget;
    let mut moves: Vec<(f32, AssetId<Image>, u32)> = Vec::new();
    for (id, &(want, ..)) in ids.iter().zip(&sides) {
        let p = stream.pictures.get_mut(id).unwrap();
        p.want = want;
        let up = want > p.side;
        let down = want < p.side && over;
        if (up || down) && p.loading.is_none() {
            moves.push(((want as f32 / p.side as f32).ln().abs(), *id, want));
        }
    }
    let busy = stream.pictures.values().filter(|p| p.loading.is_some()).count();
    moves.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pool = AsyncComputeTaskPool::get_or_init(TaskPool::default);
    for (_, id, side) in moves.into_iter().take(LOADS.saturating_sub(busy)) {
        let p = stream.pictures.get_mut(&id).unwrap();
        p.loading = Some(match &p.source {
            Source::Named(name, sampler) => {
                let (name, sampler) = (name.clone(), sampler.clone());
                pool.spawn(async move {
                    crate::pictures::view_picture(name, sampler, side)
                        .await
                        .map(|(image, full, _)| (image, full))
                })
            }
            Source::Made(make) => {
                let make = make.clone();
                pool.spawn(async move { make(side) })
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_screen_size() {
        assert_eq!(level_for(5000.0, 2048), 2048);
        assert_eq!(level_for(600.0, 2048), 1024);
        assert_eq!(level_for(512.0, 2048), 512);
        assert_eq!(level_for(1.0, 2048), MIN_SIDE);
        assert_eq!(level_for(1.0, 16), 16);
    }

    #[test]
    fn a_cut_out_piece_counts_the_whole_picture() {
        let torso = GlobalTransform::from(Transform::from_scale(Vec3::new(2.0, 2.0, 1.0)));
        let eyes = [(Vec3::new(0.0, 0.0, 12.0), 771.0)];
        let want = pixels_wanted(&eyes, &default(), Shape::Torso.smallest_cut(), &torso, None);
        assert_eq!(level_for(want, 585), 585);
    }

    #[test]
    fn the_biggest_shrink_first_to_fit() {
        let mb = 1 << 20;
        let mut sides = [(2048, 2048, 20 * mb), (256, 256, mb / 2), (64, 64, mb / 16)];
        fit(&mut sides, 8 * mb);
        assert_eq!(sides.map(|s| s.0), [1024, 256, 64]);
        let mut sides = [(1024, 1024, 4 * mb), (1024, 1024, 4 * mb)];
        fit(&mut sides, 3 * mb);
        assert_eq!(sides.map(|s| s.0), [512, 512]);
        let mut tiny = [(64, 64, mb)];
        fit(&mut tiny, 1);
        assert_eq!(tiny[0].0, MIN_SIDE);
    }
}
