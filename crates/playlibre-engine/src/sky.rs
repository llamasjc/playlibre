//! The sky itself: a ball round the camera, behind the stars.

use bevy::asset::embedded_asset;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::pbr::{Material, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;

use crate::view::{CameraRig, EngineSet, EngineState};
use crate::view_effects::{SKY_DISTANCE, SkyLook, sky_look};

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "sky.wesl");
    app.add_plugins(MaterialPlugin::<SkyMaterial>::default())
        .add_systems(Update, sync_sky.after(EngineSet::Sync));
}

/// How far the sky is: past every corner of a skybox (see
/// [`crate::sky_pictures`]), so a game's skybox is drawn over it.
const DISTANCE: f32 = SKY_DISTANCE * 2.0;
pub(crate) const DOME_BIAS: f32 = -SKY_DISTANCE * 4.0;

/// The sunrise and sunset glow on the horizon.
const GLOW: Vec4 = Vec4::new(1.0, 0.33, 0.1, 1.0);

pub(crate) const HAZE_TIGHTNESS: f32 = 8.0;

pub(crate) fn haze(daylight: f32) -> f32 {
    0.05 + 0.25 * daylight
}

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
struct Colours {
    zenith: Vec4,
    horizon: Vec4,
    glow: Vec4,
    sun: Vec4,
    light: Vec4,
    light_colour: Vec4,
}

impl Colours {
    fn of(look: &SkyLook) -> Self {
        let linear = |c: Color| {
            let l = c.to_linear();
            Vec4::new(l.red, l.green, l.blue, 1.0)
        };
        let light = linear(look.light_colour).truncate() * haze(look.daylight);
        Self {
            zenith: linear(look.zenith),
            horizon: linear(look.horizon),
            glow: GLOW,
            sun: look.sun_dir.extend(look.glow),
            light: look.light_dir.extend(HAZE_TIGHTNESS),
            light_colour: light.extend(1.0),
        }
    }

    fn moved(&self, other: &Self) -> bool {
        let far = |a: Vec4, b: Vec4| (a - b).abs().max_element() > 1.0 / 1024.0;
        far(self.zenith, other.zenith)
            || far(self.horizon, other.horizon)
            || far(self.light_colour, other.light_colour)
            || (self.sun.w - other.sun.w).abs() > 0.01
            || self.sun.truncate().angle_between(other.sun.truncate()) > 0.005
            || self.light.truncate().angle_between(other.light.truncate()) > 0.005
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub(crate) struct SkyMaterial {
    #[uniform(0)]
    colours: Colours,
}

impl Material for SkyMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://playlibre_engine/sky.wesl".into())
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn depth_bias(&self) -> f32 {
        DOME_BIAS
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }
}

#[derive(Component)]
struct SkyBall;

/// How long a game's skybox is up, in seconds, before the sky behind it is
/// left out: its shaders may still be on their way.
const COVERED_AFTER: f32 = 3.0;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_sky(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<SkyMaterial>>,
    rigs: Query<&Transform, (With<CameraRig>, Without<SkyBall>)>,
    pictures: Res<crate::sky_pictures::SkyPictures>,
    time: Res<Time<Real>>,
    mut covered: Local<f32>,
    mut balls: Query<(&mut Transform, &mut Visibility, &MeshMaterial3d<SkyMaterial>), With<SkyBall>>,
) {
    *covered = if pictures.covers { *covered + time.delta_secs() } else { 0.0 };
    let look = sky_look(&engine.tree.borrow()).filter(|_| *covered < COVERED_AFTER);
    let Some(look) = look else {
        for (_, mut visibility, _) in &mut balls {
            visibility.set_if_neq(Visibility::Hidden);
        }
        return;
    };
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let colours = Colours::of(&look);
    if let Ok((mut transform, mut visibility, handle)) = balls.single_mut() {
        if transform.translation != eye {
            transform.translation = eye;
        }
        visibility.set_if_neq(Visibility::Inherited);
        if materials.get(&handle.0).is_some_and(|m| m.colours.moved(&colours))
            && let Some(mut m) = materials.get_mut(&handle.0)
        {
            m.colours = colours;
        }
        return;
    }
    commands.spawn((
        SkyBall,
        Mesh3d(meshes.add(crate::clouds::ball_mesh())),
        MeshMaterial3d(materials.add(SkyMaterial { colours })),
        Transform::from_translation(eye).with_scale(Vec3::splat(DISTANCE)),
        bevy::light::NotShadowCaster,
        bevy::light::NotShadowReceiver,
        NoFrustumCulling,
    ));
}
