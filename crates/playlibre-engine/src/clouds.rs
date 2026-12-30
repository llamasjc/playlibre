//! Clouds: one flat layer high over the world, drawn in a shader on a ball
//! round the camera.

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::camera::visibility::NoFrustumCulling;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{Material, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use playlibre_instance::{ClassKind, InstanceTree, Property};

use crate::view::{CameraRig, EngineSet, EngineState, GraphicsQuality};

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "clouds.wesl");
    app.add_plugins(MaterialPlugin::<CloudMaterial>::default())
        .add_systems(Update, sync_clouds.after(EngineSet::Sync));
}

/// Where the clouds are drawn, inside the stars, sun and moon.
const RADIUS: f32 = 50_000.0;
/// The layer's bottom and top, in studs.
const BOTTOM: f32 = 900.0;
const TOP: f32 = 2100.0;

/// What the clouds look like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudCover {
    pub cover: f32,
    pub density: f32,
    pub colour: Color,
}

/// The clouds the first Clouds in Terrain asks for, or a light cover when
/// there is none. None when they are switched off.
pub fn cloud_cover(tree: &InstanceTree) -> Option<CloudCover> {
    let ws = tree.workspace();
    let clouds = tree
        .find_first_child_of_class(ws, ClassKind::Terrain)
        .ok()
        .flatten()
        .and_then(|t| tree.find_first_child_of_class(t, ClassKind::Clouds).ok().flatten());
    let Some(clouds) = clouds else {
        return Some(CloudCover { cover: 0.4, density: 0.6, colour: Color::WHITE });
    };
    if tree.get_bool(clouds, Property::Enabled) == Some(false) {
        return None;
    }
    let n = |p, d: f64| tree.get_number(clouds, p).unwrap_or(d) as f32;
    let colour = tree.get_color(clouds, Property::Color).map_or(Color::WHITE, |c| Color::srgb(c.r, c.g, c.b));
    Some(CloudCover {
        cover: n(Property::Cover, 0.5).clamp(0.0, 1.0),
        density: n(Property::Density, 0.7).clamp(0.0, 1.0),
        colour,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
struct CloudLook {
    light: Vec4,
    light_colour: Vec4,
    horizon: Vec4,
    zenith: Vec4,
    shape: Vec4,
    tint: Vec4,
    layer: Vec4,
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub(crate) struct CloudMaterial {
    #[uniform(0)]
    look: CloudLook,
    #[texture(1, dimension = "3d")]
    #[sampler(2)]
    noise: Handle<Image>,
}

impl Material for CloudMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://playlibre_engine/clouds.wesl".into())
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }

    fn depth_bias(&self) -> f32 {
        -RADIUS * 0.6
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &bevy::pbr::MaterialPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _: &bevy::mesh::MeshVertexBufferLayoutRef,
        _: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        if crate::bevy_shaders::LEAN
            && let Some(fragment) = descriptor.fragment.as_mut()
        {
            fragment.shader_defs.push("LEAN".into());
        }
        Ok(())
    }
}

#[derive(Component)]
struct CloudBall;

const NOISE_SIZE: u32 = 64;

fn mix_hash(x: u32, y: u32, z: u32, salt: u32) -> u32 {
    let mut h = x.wrapping_mul(0x8DA6_B343) ^ y.wrapping_mul(0xD816_3841) ^ z.wrapping_mul(0xCB1A_B31F);
    h ^= salt.wrapping_mul(0x165_667B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h
}

fn unit(h: u32) -> f32 {
    (h & 0xFF_FFFF) as f32 / 0x100_0000 as f32
}

struct Lattice {
    period: u32,
    values: Vec<f32>,
    points: Vec<Vec3>,
}

impl Lattice {
    fn new(period: u32, salt: u32, points: bool) -> Self {
        debug_assert!(period.is_power_of_two());
        let n = (period * period * period) as usize;
        let mut values = Vec::with_capacity(if points { 0 } else { n });
        let mut jitter = Vec::with_capacity(if points { n } else { 0 });
        for z in 0..period {
            for y in 0..period {
                for x in 0..period {
                    if points {
                        jitter.push(Vec3::new(
                            unit(mix_hash(x, y, z, salt)),
                            unit(mix_hash(x, y, z, salt + 1)),
                            unit(mix_hash(x, y, z, salt + 2)),
                        ));
                    } else {
                        values.push(unit(mix_hash(x, y, z, salt)));
                    }
                }
            }
        }
        Self { period, values, points: jitter }
    }

    fn index(&self, x: i64, y: i64, z: i64) -> usize {
        let (p, m) = (i64::from(self.period), i64::from(self.period - 1));
        (((z & m) * p + (y & m)) * p + (x & m)) as usize
    }

    /// Smooth noise in 0..1 that repeats every `period` cells.
    fn value_noise(&self, p: Vec3) -> f32 {
        let i = p.floor();
        let f = p - i;
        let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
        let (x, y, z) = (i.x as i64, i.y as i64, i.z as i64);
        let at = |a: i64, b: i64, c: i64| self.values[self.index(x + a, y + b, z + c)];
        let x00 = at(0, 0, 0) + (at(1, 0, 0) - at(0, 0, 0)) * u.x;
        let x10 = at(0, 1, 0) + (at(1, 1, 0) - at(0, 1, 0)) * u.x;
        let x01 = at(0, 0, 1) + (at(1, 0, 1) - at(0, 0, 1)) * u.x;
        let x11 = at(0, 1, 1) + (at(1, 1, 1) - at(0, 1, 1)) * u.x;
        let y0 = x00 + (x10 - x00) * u.y;
        let y1 = x01 + (x11 - x01) * u.y;
        y0 + (y1 - y0) * u.z
    }

    /// 1 at the middle of round cells that repeat every `period` cells, 0 at their edges.
    fn cells(&self, p: Vec3) -> f32 {
        let i = p.floor();
        let (x, y, z) = (i.x as i64, i.y as i64, i.z as i64);
        let mut near = f32::MAX;
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let c = i + Vec3::new(dx as f32, dy as f32, dz as f32);
                    let jitter = self.points[self.index(x + dx, y + dy, z + dz)];
                    near = near.min((c + jitter).distance_squared(p));
                }
            }
        }
        (1.0 - near.sqrt()).clamp(0.0, 1.0)
    }
}

/// The clouds' shapes, repeating in every direction: billowy lumps in red,
/// and finer bumps that wear their edges away in green.
pub fn cloud_noise(size: u32) -> Vec<u8> {
    let octaves: Vec<Lattice> =
        [4u32, 8, 16, 32].into_iter().enumerate().map(|(o, f)| Lattice::new(f, o as u32, false)).collect();
    let cell = |period: u32, salt: u32| Lattice::new(period, salt, true);
    let lumps = [cell(4, 10), cell(8, 20), cell(16, 30)];
    let fine = [cell(8, 40), cell(16, 50), cell(32, 60)];
    let mut out = Vec::with_capacity((size * size * size * 2) as usize);
    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let p = Vec3::new(x as f32, y as f32, z as f32) / size as f32;
                let mut fbm = 0.0;
                let mut amp = 0.5;
                for octave in &octaves {
                    fbm += octave.value_noise(p * octave.period as f32) * amp;
                    amp *= 0.5;
                }
                let fbm = fbm / 0.9375;
                let lumps = lumps[0].cells(p * 4.0) * 0.625
                    + lumps[1].cells(p * 8.0) * 0.25
                    + lumps[2].cells(p * 16.0) * 0.125;
                let base = ((fbm + 1.0 - lumps) / (2.0 - lumps)).clamp(0.0, 1.0);
                let fine = fine[0].cells(p * 8.0) * 0.625
                    + fine[1].cells(p * 16.0) * 0.25
                    + fine[2].cells(p * 32.0) * 0.125;
                out.push((base * 255.0) as u8);
                out.push((fine.clamp(0.0, 1.0) * 255.0) as u8);
            }
        }
    }
    out
}

fn noise_image() -> Image {
    let mut image = Image::new(
        Extent3d { width: NOISE_SIZE, height: NOISE_SIZE, depth_or_array_layers: NOISE_SIZE },
        TextureDimension::D3,
        cloud_noise(NOISE_SIZE),
        TextureFormat::Rg8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

/// A ball seen from inside.
pub(crate) fn ball_mesh() -> Mesh {
    let mut mesh = Sphere::new(1.0).mesh().uv(32, 18);
    if let Some(Indices::U32(i)) = mesh.indices_mut() {
        for t in i.as_chunks_mut::<3>().0 {
            t.swap(1, 2);
        }
    } else if let Some(Indices::U16(i)) = mesh.indices_mut() {
        for t in i.as_chunks_mut::<3>().0 {
            t.swap(1, 2);
        }
    }
    debug_assert_eq!(mesh.primitive_topology(), PrimitiveTopology::TriangleList);
    mesh
}

fn linear(c: Color) -> Vec4 {
    let l = c.to_linear();
    Vec4::new(l.red, l.green, l.blue, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn sync_clouds(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<CloudMaterial>>,
    mut images: ResMut<Assets<Image>>,
    quality: Option<Res<GraphicsQuality>>,
    time: Res<Time>,
    rigs: Query<&Transform, (With<CameraRig>, Without<CloudBall>)>,
    mut balls: Query<(&mut Transform, &mut Visibility, &MeshMaterial3d<CloudMaterial>), With<CloudBall>>,
    mut noise: Local<Option<Handle<Image>>>,
) {
    let (cover, sky) = {
        let tree = engine.tree.borrow();
        (cloud_cover(&tree), crate::view::sky_now(&tree))
    };
    let shown = cover.filter(|_| quality.as_ref().is_none_or(|q| q.clouds()));
    let Some(cover) = shown else {
        for (_, mut visibility, _) in &mut balls {
            visibility.set_if_neq(Visibility::Hidden);
        }
        return;
    };
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let strength = (sky.illuminance / 10_000.0).clamp(0.0, 1.5) * 3.0 + 0.02;
    let look = CloudLook {
        light: sky.light_dir.extend(sky.daylight),
        light_colour: linear(sky.light_colour).truncate().extend(strength),
        horizon: linear(sky.horizon),
        zenith: linear(sky.zenith),
        shape: Vec4::new(
            cover.cover,
            cover.density,
            (time.elapsed_secs() - time.elapsed_secs_wrapped()).round(),
            0.0,
        ),
        tint: linear(cover.colour).truncate().extend(0.0),
        layer: Vec4::new(BOTTOM, TOP, crate::sky::haze(sky.daylight), crate::sky::HAZE_TIGHTNESS),
    };
    if let Ok((mut transform, mut visibility, handle)) = balls.single_mut() {
        if transform.translation != eye {
            transform.translation = eye;
        }
        visibility.set_if_neq(Visibility::Inherited);
        if materials.get(&handle.0).is_some_and(|m| m.look != look)
            && let Some(mut m) = materials.get_mut(&handle.0)
        {
            m.look = look;
        }
        return;
    }
    let noise = noise.get_or_insert_with(|| images.add(noise_image())).clone();
    commands.spawn((
        CloudBall,
        Mesh3d(meshes.add(ball_mesh())),
        MeshMaterial3d(materials.add(CloudMaterial { look, noise })),
        Transform::from_translation(eye).with_scale(Vec3::splat(RADIUS)),
        bevy::light::NotShadowCaster,
        bevy::light::NotShadowReceiver,
        NoFrustumCulling,
    ));
}
