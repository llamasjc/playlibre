//! Drawing the look classes: bloom and colour correction (in Lighting or
//! the camera), selection boxes and beams. Atmosphere is drawn with the
//! fog, in `view::update_lighting`.

use std::collections::HashMap;

use bevy::camera::visibility::NoFrustumCulling;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::post_process::dof::{BlurZones, DepthOfField, DepthOfFieldMode};
use bevy::prelude::*;
use bevy::render::view::ColorGrading;
use playlibre_instance::geometry::Region;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::sprites::{Batch, Colours, Paint, Painter, Shape, Sprite};
use crate::view::{CameraRig, EngineSet, EngineState, PartMeshes, to_bevy};

pub(crate) fn build(app: &mut App) {
    app.init_resource::<crate::sky_pictures::SkyPictures>();
    app.add_systems(
        Update,
        (
            sync_screen_effects,
            draw_selection_boxes,
            draw_handle_adornments,
            sync_beams,
            sync_sky,
            crate::sky_pictures::sync_skybox,
            crate::sky_pictures::sync_body_pictures,
            sync_trails,
        )
            .after(EngineSet::Sync),
    );
    crate::clouds::build(app);
    crate::colour_filter::build(app);
    crate::sun_rays::build(app);
    crate::finish::build(app);
}

/// The first enabled `class` inside Lighting or the workspace's camera.
fn effect(tree: &InstanceTree, class: ClassKind) -> Option<InstanceId> {
    let ws = tree.workspace();
    let camera = tree.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten();
    [tree.service(ClassKind::Lighting), camera]
        .into_iter()
        .flatten()
        .flat_map(|holder| tree.children(holder).map(|c| c.to_vec()).unwrap_or_default())
        .find(|c| tree.class(*c) == Ok(class) && tree.get_bool(*c, Property::Enabled) != Some(false))
}

/// How strong, how wide and from how bright bloom is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomLook {
    pub intensity: f32,
    pub spread: f32,
    pub threshold: f32,
    pub additive: bool,
}

pub const NEON_BLOOM: BloomLook = BloomLook { intensity: 0.25, spread: 0.3, threshold: 2.0, additive: true };

/// How bright a white surface in full sun is before tone mapping, at the
/// default Lighting.Brightness of 2: the sun's 10,000 lux at half strength
/// (see `SCENE_LIGHT`), spread over the surface (divided by pi) and scaled
/// by the camera's default exposure (EV100 9.7). A bloom's Threshold counts in these units, so 1 is sunlit
/// white and the default of 2 only catches what is twice as bright.
///
/// Thresholds used to be 0.6 of the number given, so the default became
/// 1.2, below every sunlit part: sunny scenes got a soft glow round all
/// their bright parts, and small parts such as a robot arm looked lifted
/// off the ground.
pub const SUNLIT_WHITE: f32 = 1.6;

/// The bloom the tree asks for, if any.
pub fn bloom_look(tree: &InstanceTree) -> Option<BloomLook> {
    let id = effect(tree, ClassKind::BloomEffect)?;
    let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
    Some(BloomLook {
        // A bloom of intensity 1 is a soft glow; 0 is none.
        intensity: (n(Property::BloomIntensity, 1.0) * 0.45).clamp(0.0, 1.0),
        spread: (n(Property::BloomSize, 24.0) / 56.0).clamp(0.0, 0.95),
        threshold: (n(Property::Threshold, 2.0) * SUNLIT_WHITE).max(0.0),
        additive: true,
    })
}

/// The colour grading before a game's own. Tone mapping already draws a
/// part in the sun close to its Color; extra contrast and saturation on top
/// of it turned brown parts orange and dark ones black, so there is only a
/// touch of colour here.
pub fn base_grading() -> ColorGrading {
    let mut out = ColorGrading::default();
    out.global.post_saturation = 1.06;
    // Too little to see, but it keeps the contrast and tint steps in the
    // shader from the start: a game that turns one on would otherwise wait
    // for a new one to be made, and show wrong colours until then.
    out.global.temperature = 1e-6;
    for section in [&mut out.midtones, &mut out.highlights] {
        section.contrast = 1.0 + 1e-5;
    }
    out
}

/// The first enabled ColorGradingEffect inside Lighting or the workspace's camera.
fn grading_effect(tree: &InstanceTree) -> Option<InstanceId> {
    let ws = tree.workspace();
    let camera = tree.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten();
    [tree.service(ClassKind::Lighting), camera]
        .into_iter()
        .flatten()
        .flat_map(|holder| tree.children(holder).map(|c| c.to_vec()).unwrap_or_default())
        .find(|c| {
            matches!(tree.get(*c, Property::OtherClass), Ok(PropertyValue::String(n)) if n == "ColorGradingEffect")
                && !matches!(tree.get_extra(*c, "Enabled"), Ok(Some(PropertyValue::Bool(false))))
        })
}

/// The tone mapping the tree asks for: Retro on a ColorGradingEffect is
/// the older, harsher look.
pub fn tonemapping(tree: &InstanceTree) -> Tonemapping {
    let retro = grading_effect(tree).is_some_and(
        |id| matches!(tree.get_extra(id, "TonemapperPreset"), Ok(Some(PropertyValue::Number(n))) if n == 1.0),
    );
    if retro { Tonemapping::ReinhardLuminance } else { Tonemapping::AcesFitted }
}

/// Lighting's ExposureCompensation, in stops.
pub fn exposure_compensation(tree: &InstanceTree) -> f32 {
    match tree.service(ClassKind::Lighting).map(|l| tree.get_extra(l, "ExposureCompensation")) {
        Some(Ok(Some(PropertyValue::Number(e)))) => e.clamp(-3.0, 3.0) as f32,
        _ => 0.0,
    }
}

fn effects(tree: &InstanceTree, class: ClassKind) -> Vec<InstanceId> {
    let ws = tree.workspace();
    let camera = tree.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten();
    [tree.service(ClassKind::Lighting), camera]
        .into_iter()
        .flatten()
        .flat_map(|holder| tree.children(holder).map(|c| c.to_vec()).unwrap_or_default())
        .filter(|c| tree.class(*c) == Ok(class) && tree.get_bool(*c, Property::Enabled) != Some(false))
        .collect()
}

/// The colour grading the tree's colour corrections ask for, all of them
/// stacked (the default when there's none).
///
/// The default adds a little colour and contrast of its own. A colour
/// correction that adds more replaces that extra instead of being stacked on
/// it: both together pushed bright colours past what the screen can show
/// (yellow ground drawn orange, leaves pure green). One that takes colour or
/// contrast away still takes it from the default.
pub fn grading(tree: &InstanceTree) -> ColorGrading {
    let mut out = base_grading();
    let ids = effects(tree, ClassKind::ColorCorrectionEffect);
    if ids.is_empty() {
        return out;
    }
    let sum = |p| ids.iter().map(|id| tree.get_number(*id, p).unwrap_or(0.0) as f32).sum::<f32>();
    let blend =
        |base: f32, more: f32| if more > 0.0 { (1.0 + more).max(base) } else { base * (1.0 + more).max(0.0) };
    out.global.exposure = sum(Property::Brightness) * 2.0;
    out.global.post_saturation = blend(out.global.post_saturation, sum(Property::Saturation));
    let contrast = sum(Property::Contrast);
    for section in [&mut out.midtones, &mut out.highlights] {
        section.contrast = blend(section.contrast, contrast);
    }
    let mut tint = Vec3::ONE;
    for id in &ids {
        if let Some(c) = tree.get_color(*id, Property::TintColor) {
            tint *= Vec3::new(c.r, c.g, c.b);
        }
    }
    if tint != Vec3::ONE {
        // The tint multiplies the picture: white becomes the tint.
        let lin = Color::srgb(tint.x, tint.y, tint.z).to_linear();
        let (r, g, b) = (lin.red, lin.green, lin.blue);
        let x = 0.4124 * r + 0.3576 * g + 0.1805 * b;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = 0.0193 * r + 0.1192 * g + 0.9505 * b;
        let sum = x + y + z;
        if sum > 1e-4 {
            out.global.temperature = (x / sum - 0.3127).clamp(-0.2, 0.2);
            out.global.tint = (0.329 - y / sum).clamp(-0.2, 0.2);
            out.global.exposure += y.max(0.01).log2();
        }
    }
    out
}

fn kept_effects(tree: &InstanceTree, class: ClassKind) -> Vec<InstanceId> {
    effects(tree, class)
        .into_iter()
        .filter(|id| !matches!(tree.get_extra(*id, "Enabled"), Ok(Some(PropertyValue::Bool(false)))))
        .collect()
}

/// How many pixels wide full blur is, in a view 1080 pixels high.
const FULL_BLUR: f32 = 32.0;

/// What is blurred: things nearer than `near_end` and farther than
/// `far_start` studs, and how many pixels wide the blur gets there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurLook {
    pub near_end: f32,
    pub near: f32,
    pub far_start: f32,
    pub far: f32,
    /// The widest blur, in pixels.
    pub widest: f32,
}

pub fn blur_look(tree: &InstanceTree) -> Option<BlurLook> {
    let blur = kept_effects(tree, ClassKind::BlurEffect)
        .iter()
        .map(|id| kept_number(tree, *id, "Size", 24.0).clamp(0.0, 56.0))
        .fold(0.0, f32::max);
    if blur >= 0.5 {
        // Everything, as wide in every view.
        return Some(BlurLook {
            near_end: 0.0,
            near: 0.0,
            far_start: 0.0,
            far: f32::MAX.sqrt(),
            widest: blur,
        });
    }
    let id = *kept_effects(tree, ClassKind::DepthOfFieldEffect).first()?;
    let focus = kept_number(tree, id, "FocusDistance", 0.05).clamp(0.0, 200.0);
    // Nothing is blurred this far to both sides of the focus.
    let radius = kept_number(tree, id, "InFocusRadius", 10.0).clamp(0.0, 50.0);
    let far = FULL_BLUR * kept_number(tree, id, "FarIntensity", 0.75).clamp(0.0, 1.0);
    let near_end = (focus - radius).max(0.0);
    let near = if near_end > 0.0 {
        FULL_BLUR * kept_number(tree, id, "NearIntensity", 0.75).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let widest = far.max(near);
    (widest >= 0.5).then_some(BlurLook { near_end, near, far_start: focus + radius, far, widest })
}

fn depth_of_field(look: BlurLook) -> DepthOfField {
    DepthOfField {
        mode: DepthOfFieldMode::Gaussian,
        max_circle_of_confusion_diameter: look.widest,
        zones: Some(BlurZones {
            near_end: look.near_end,
            near_diameter: look.near,
            far_start: look.far_start,
            far_diameter: look.far,
        }),
        ..default()
    }
}

/// Whether the graphics can draw the glow (bloom): it draws into a picture
/// format that some browsers' WebGL 2 can't draw into, and there the whole
/// 3D view failed for as long as a game had a glow on.
fn glow_works(device: Option<&bevy::render::renderer::RenderDevice>) -> bool {
    !cfg!(target_arch = "wasm32")
        || device.is_none_or(|d| {
            d.features().contains(bevy::render::settings::WgpuFeatures::RG11B10UFLOAT_RENDERABLE)
        })
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn sync_screen_effects(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    cameras: Query<
        (Entity, Option<&Bloom>, Option<&ColorGrading>, Option<&Tonemapping>, Option<&DepthOfField>),
        With<CameraRig>,
    >,
    mut shown: Local<Option<BloomLook>>,
    mut blurred: Local<Option<BlurLook>>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    shared: Option<Res<crate::view::SharedMaterials>>,
    mut neon: Local<(u32, bool)>,
) {
    let tree = engine.tree.borrow();
    if neon.0.is_multiple_of(30) {
        neon.1 = shared.as_ref().is_none_or(|s| s.glows());
    }
    neon.0 = neon.0.wrapping_add(1);
    let wanted = match bloom_look(&tree) {
        Some(look) if quality.as_ref().is_none_or(|q| q.bloom()) => Some(look),
        _ => (neon.1 && quality.as_ref().is_none_or(|q| q.neon_bloom())).then_some(NEON_BLOOM),
    }
    .filter(|_| glow_works(device.as_deref()));
    let grade = grading(&tree);
    let tone = tonemapping(&tree);
    let blur = blur_look(&tree).filter(|_| !cfg!(target_arch = "wasm32"));
    for (entity, bloom, current, current_tone, dof) in &cameras {
        if blur != *blurred || blur.is_some() != dof.is_some() {
            match blur {
                Some(look) => {
                    commands.entity(entity).insert(depth_of_field(look));
                }
                None => {
                    commands.entity(entity).remove::<DepthOfField>();
                }
            }
        }
        if current_tone != Some(&tone) {
            commands.entity(entity).insert(tone);
        }
        if wanted != *shown || (wanted.is_some() != bloom.is_some()) {
            match wanted {
                Some(look) => {
                    commands.entity(entity).insert(Bloom {
                        intensity: look.intensity,
                        low_frequency_boost: look.spread,
                        prefilter: BloomPrefilter { threshold: look.threshold, threshold_softness: 0.3 },
                        composite_mode: if look.additive {
                            BloomCompositeMode::Additive
                        } else {
                            BloomCompositeMode::EnergyConserving
                        },
                        max_mip_dimension: 256,
                        ..Bloom::NATURAL
                    });
                }
                None => {
                    commands.entity(entity).remove::<(Bloom, bevy::camera::Hdr)>();
                }
            }
        }
        if current != Some(&grade) {
            commands.entity(entity).insert(grade.clone());
        }
    }
    *shown = wanted;
    *blurred = blur;
}

/// The smallest upright box round `id`: a part's box, or everything in a model.
fn bounds(
    tree: &InstanceTree,
    id: InstanceId,
) -> Option<(playlibre_instance::Vec3, playlibre_instance::Vec3)> {
    let class = tree.class(id).ok()?;
    let parts = if class.is_physical() {
        vec![id]
    } else {
        tree.descendants(id)
            .ok()?
            .into_iter()
            .filter(|d| tree.class(*d).is_ok_and(|c| c.is_physical()))
            .collect()
    };
    let mut out: Option<(playlibre_instance::Vec3, playlibre_instance::Vec3)> = None;
    for p in parts {
        let Some((lo, hi)) = Region::of_part(tree, p).map(Region::bounds) else { continue };
        out = Some(match out {
            None => (lo, hi),
            Some((a, b)) => (
                playlibre_instance::Vec3::new(a.x.min(lo.x), a.y.min(lo.y), a.z.min(lo.z)),
                playlibre_instance::Vec3::new(b.x.max(hi.x), b.y.max(hi.y), b.z.max(hi.z)),
            ),
        });
    }
    out
}

/// Each visible selection box: its colour and the box it outlines (the
/// Adornee's, or its parent's when that is empty).
pub fn selection_boxes(tree: &InstanceTree) -> Vec<(playlibre_instance::Color3, Vec3, Vec3)> {
    let mut out = Vec::new();
    for id in tree.descendants_of_class(tree.root(), ClassKind::SelectionBox) {
        if tree.get_bool(id, Property::Visible) == Some(false) {
            continue;
        }
        let target = tree.get_ref(id, Property::Adornee).or_else(|| tree.parent(id).ok().flatten());
        let Some((lo, hi)) = target.and_then(|t| bounds(tree, t)) else { continue };
        let colour =
            tree.get_color(id, Property::SelectionColor).unwrap_or(playlibre_instance::Color3::WHITE);
        let pad = tree.get_number(id, Property::LineThickness).unwrap_or(0.15) as f32 / 2.0;
        let (lo, hi) = (to_bevy(lo) - Vec3::splat(pad), to_bevy(hi) + Vec3::splat(pad));
        out.push((colour, (lo + hi) / 2.0, hi - lo));
    }
    out
}

fn draw_selection_boxes(engine: NonSend<EngineState>, mut gizmos: Gizmos) {
    let tree = engine.tree.borrow();
    for (c, center, size) in selection_boxes(&tree) {
        gizmos.cube(Transform::from_translation(center).with_scale(size), Color::srgb(c.r, c.g, c.b));
    }
}

/// What a handle adornment looks like.
#[derive(Debug, Clone, PartialEq)]
pub enum AdornmentKind {
    Box(Vec3),
    Sphere(f32),
    Cylinder { radius: f32, height: f32 },
    Cone { radius: f32, height: f32 },
    Line(f32),
    Lines(Vec<(Vec3, Vec3)>),
}

/// A handle adornment to draw: its shape, where it is and its colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Adornment {
    pub kind: AdornmentKind,
    pub at: Transform,
    pub colour: playlibre_instance::Color3,
    pub transparency: f32,
}

fn kept_number(tree: &InstanceTree, id: InstanceId, key: &str, default: f32) -> f32 {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) => n as f32,
        _ => default,
    }
}

fn kept_vec3(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<playlibre_instance::Vec3> {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Vec3(v))) => Some(v),
        _ => None,
    }
}

fn parse_lines(text: &str) -> Vec<(Vec3, Vec3)> {
    text.split(';')
        .filter_map(|line| {
            let n: Vec<f32> = line.split(',').filter_map(|v| v.parse().ok()).collect();
            (n.len() == 6).then(|| (Vec3::new(n[0], n[1], n[2]), Vec3::new(n[3], n[4], n[5])))
        })
        .collect()
}

/// Each visible handle adornment with a part to follow.
pub fn handle_adornments(tree: &InstanceTree) -> Vec<Adornment> {
    let mut out = Vec::new();
    for id in tree.descendants_of_class(tree.root(), ClassKind::Other) {
        let Ok(PropertyValue::String(class)) = tree.get(id, Property::OtherClass) else { continue };
        let kind = match class.as_str() {
            "BoxHandleAdornment" => AdornmentKind::Box(to_bevy(
                kept_vec3(tree, id, "Size").unwrap_or(playlibre_instance::Vec3::new(1.0, 1.0, 1.0)),
            )),
            "SphereHandleAdornment" => AdornmentKind::Sphere(kept_number(tree, id, "Radius", 1.0)),
            "CylinderHandleAdornment" => AdornmentKind::Cylinder {
                radius: kept_number(tree, id, "Radius", 1.0),
                height: kept_number(tree, id, "Height", 1.0),
            },
            "ConeHandleAdornment" => AdornmentKind::Cone {
                radius: kept_number(tree, id, "Radius", 0.5),
                height: kept_number(tree, id, "Height", 2.0),
            },
            "LineHandleAdornment" => AdornmentKind::Line(kept_number(tree, id, "Length", 5.0)),
            "WireframeHandleAdornment" => match tree.get_extra(id, "playlibre.lines") {
                Ok(Some(PropertyValue::String(text))) => AdornmentKind::Lines(parse_lines(&text)),
                _ => continue,
            },
            _ => continue,
        };
        if matches!(tree.get_extra(id, "Visible"), Ok(Some(PropertyValue::Bool(false)))) {
            continue;
        }
        let Ok(Some(PropertyValue::Ref(Some(part)))) = tree.get_extra(id, "playlibre.adornee") else {
            continue;
        };
        let (Some(pos), Some(turn)) =
            (tree.get_vec3(part, Property::Position), tree.get_vec3(part, Property::Orientation))
        else {
            continue;
        };
        let base =
            Transform::from_translation(to_bevy(pos)).with_rotation(crate::physics::orientation_quat(turn));
        let offset = Transform::from_translation(
            kept_vec3(tree, id, "playlibre.offset_position").map_or(Vec3::ZERO, to_bevy),
        )
        .with_rotation(
            kept_vec3(tree, id, "playlibre.offset_orientation")
                .map_or(Quat::IDENTITY, crate::physics::orientation_quat),
        );
        let colour = match tree.get_extra(id, "Color3") {
            Ok(Some(PropertyValue::Color3(c))) => c,
            _ => playlibre_instance::Color3::new(13.0 / 255.0, 105.0 / 255.0, 172.0 / 255.0),
        };
        let transparency = kept_number(tree, id, "Transparency", 0.0);
        if transparency >= 1.0 {
            continue;
        }
        out.push(Adornment { kind, at: base * offset, colour, transparency });
    }
    out
}

fn draw_handle_adornments(engine: NonSend<EngineState>, mut gizmos: Gizmos) {
    let tree = engine.tree.borrow();
    for a in handle_adornments(&tree) {
        let colour = Color::srgba(a.colour.r, a.colour.g, a.colour.b, 1.0 - a.transparency);
        let iso = Isometry3d::new(a.at.translation, a.at.rotation);
        // Cylinders and cones run along the adornment's Z.
        let along_z = Isometry3d::new(
            a.at.translation,
            a.at.rotation * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        );
        match &a.kind {
            AdornmentKind::Box(size) => {
                gizmos.cube(a.at.with_scale(*size), colour);
            }
            AdornmentKind::Sphere(r) => {
                gizmos.sphere(iso, *r, colour);
            }
            AdornmentKind::Cylinder { radius, height } => {
                gizmos.primitive_3d(&Cylinder::new(*radius, *height), along_z, colour);
            }
            AdornmentKind::Cone { radius, height } => {
                gizmos.primitive_3d(&Cone { radius: *radius, height: *height }, along_z, colour);
            }
            AdornmentKind::Line(length) => {
                gizmos.line(a.at.translation, a.at.transform_point(Vec3::new(0.0, 0.0, -*length)), colour);
            }
            AdornmentKind::Lines(lines) => {
                for (from, to) in lines {
                    gizmos.line(a.at.transform_point(*from), a.at.transform_point(*to), colour);
                }
            }
        }
    }
}

/// How a beam's picture repeats along it (TextureMode, numbered as the
/// public API docs number it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeamTextureMode {
    /// TextureLength times over the whole beam.
    Stretch,
    /// Once every TextureLength studs.
    Wrap,
    /// Once every TextureLength studs too (it differs only in where a
    /// moving beam's picture is pinned).
    Static,
}

/// Each enabled beam: where it runs from and to, how it bends, its widths,
/// colour, transparency, glow and picture.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamShape {
    pub id: InstanceId,
    pub from: Vec3,
    pub to: Vec3,
    /// The curve's middle control points: CurveSize0 studs out along
    /// Attachment0's X axis, and CurveSize1 studs back along Attachment1's.
    pub bend0: Vec3,
    pub bend1: Vec3,
    /// The middle width, and the width at each end.
    pub width: f32,
    pub width0: f32,
    pub width1: f32,
    /// Straight pieces the curve is drawn with (Segments).
    pub segments: u32,
    pub colour: playlibre_instance::Color3,
    pub transparency: f32,
    pub glow: f32,
    pub texture: Option<String>,
    pub texture_length: f32,
    pub texture_mode: BeamTextureMode,
    /// Picture repeats a second, from Attachment0 towards Attachment1.
    pub texture_speed: f32,
    /// Studs nearer the camera it's drawn (ZOffset).
    pub z_offset: f32,
}

impl BeamShape {
    /// Whether it bends at all.
    pub fn curved(&self) -> bool {
        let straight = |bend: Vec3, end: Vec3, other: Vec3| {
            let along = other - end;
            (bend - end).cross(along).length_squared() < 1e-8 * along.length_squared().max(1.0)
        };
        !(straight(self.bend0, self.from, self.to) && straight(self.bend1, self.to, self.from))
    }

    /// The point `t` (0 to 1) along the beam: a cubic curve through its
    /// four control points, as the public API docs describe.
    pub fn at(&self, t: f32) -> Vec3 {
        let u = 1.0 - t;
        self.from * (u * u * u)
            + self.bend0 * (3.0 * u * u * t)
            + self.bend1 * (3.0 * u * t * t)
            + self.to * (t * t * t)
    }

    /// Which way the beam runs at `t`.
    pub fn heading(&self, t: f32) -> Vec3 {
        let u = 1.0 - t;
        let d = (self.bend0 - self.from) * (3.0 * u * u)
            + (self.bend1 - self.bend0) * (6.0 * u * t)
            + (self.to - self.bend1) * (3.0 * t * t);
        d.normalize_or(self.to - self.from).normalize_or(Vec3::X)
    }

    /// The points it's drawn through, from Attachment0 to Attachment1: one
    /// straight piece unless it bends.
    pub fn points(&self) -> Vec<(f32, Vec3)> {
        let pieces = if self.curved() { self.segments.clamp(1, 1000) } else { 1 };
        (0..=pieces)
            .map(|i| {
                let t = i as f32 / pieces as f32;
                (t, self.at(t))
            })
            .collect()
    }

    /// How many times the picture repeats along `length` studs of beam.
    pub fn repeats(&self, length: f32) -> f32 {
        let per = self.texture_length.max(1e-3);
        match self.texture_mode {
            BeamTextureMode::Stretch => self.texture_length.max(0.0),
            BeamTextureMode::Wrap | BeamTextureMode::Static => length / per,
        }
    }
}

/// An attachment's place in the world and its X axis (where a beam bends towards).
fn attachment_axis(tree: &InstanceTree, attachment: InstanceId) -> Option<(Vec3, Vec3)> {
    let (point, part) = crate::movers::attachment_world(tree, attachment)?;
    let turn =
        crate::physics::orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default())
            * crate::physics::orientation_quat(
                tree.get_vec3(attachment, Property::Orientation).unwrap_or_default(),
            );
    Some((to_bevy(point), turn * Vec3::X))
}

pub fn beams(tree: &InstanceTree) -> Vec<BeamShape> {
    let mut out = Vec::new();
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::Beam) {
        if tree.get_bool(id, Property::Enabled) == Some(false) {
            continue;
        }
        let point = |p| tree.get_ref(id, p).and_then(|a| attachment_axis(tree, a));
        let (Some((from, axis0)), Some((to, axis1))) =
            (point(Property::Attachment0), point(Property::Attachment1))
        else {
            continue;
        };
        let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
        let kept = |name, d: f32| match tree.get_extra(id, name) {
            Ok(Some(PropertyValue::Number(v))) if v.is_finite() => v as f32,
            _ => d,
        };
        let (width0, width1) = (n(Property::Width0, 1.0).max(0.0), n(Property::Width1, 1.0).max(0.0));
        let texture = match tree.get_extra(id, "Texture") {
            Ok(Some(PropertyValue::String(t))) if !t.trim().is_empty() => Some(t.trim().to_owned()),
            _ => None,
        };
        out.push(BeamShape {
            id,
            from,
            to,
            bend0: from + axis0 * kept("CurveSize0", 0.0),
            bend1: to - axis1 * kept("CurveSize1", 0.0),
            width: ((width0 + width1) / 2.0).max(0.01),
            width0,
            width1,
            segments: kept("Segments", 10.0).round().clamp(1.0, 1000.0) as u32,
            colour: tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE),
            transparency: n(Property::Transparency, 0.0).clamp(0.0, 1.0),
            glow: n(Property::LightEmission, 0.0).clamp(0.0, 1.0),
            texture,
            texture_length: kept("TextureLength", 1.0),
            texture_mode: match kept("TextureMode", 0.0) as i64 {
                1 => BeamTextureMode::Wrap,
                2 => BeamTextureMode::Static,
                _ => BeamTextureMode::Stretch,
            },
            texture_speed: kept("TextureSpeed", 1.0),
            z_offset: kept("ZOffset", 0.0),
        });
    }
    out
}

/// The strip a beam is drawn as, turned to face `eye`: its two sides at
/// each point along it, its width going from Width0 to Width1, and the
/// picture's place along it (0 at Attachment0, the number of repeats at
/// Attachment1).
pub fn beam_strip(beam: &BeamShape, eye: Vec3) -> Vec<(Vec3, Vec3, f32)> {
    let points = beam.points();
    let mut total = 0.0f32;
    let mut last = beam.from;
    let mut strip = Vec::with_capacity(points.len());
    for (t, at) in points {
        total += last.distance(at);
        last = at;
        let to_eye = (eye - at).normalize_or(Vec3::Z);
        let along = beam.heading(t);
        let side = along.cross(to_eye).normalize_or(along.any_orthonormal_vector());
        let half = (beam.width0 + (beam.width1 - beam.width0) * t) / 2.0;
        let at = at + to_eye * beam.z_offset;
        strip.push((at + side * half, at - side * half, total));
    }
    let total = total.max(1e-4);
    let repeats = beam.repeats(total);
    for point in &mut strip {
        point.2 *= repeats / total;
    }
    strip
}

const STRIP_PAINT: Paint =
    Paint { picture: None, emissive: LinearRgba::BLACK, unlit: true, opaque: false, two_sided: true };

fn strip_colour(c: playlibre_instance::Color3, alpha: f32) -> Colours<1> {
    Colours::new([Color::srgba(c.r, c.g, c.b, alpha)])
}

/// How far a beam's picture has run along it at `seconds`: only the part of
/// a repeat that shows, so a beam left running for hours stays exact.
pub fn beam_scroll(speed: f32, seconds: f64) -> f32 {
    (f64::from(speed) * seconds).rem_euclid(1.0) as f32
}

#[allow(clippy::too_many_arguments)]
fn sync_beams(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut painter: Painter,
    mut images: ResMut<Assets<Image>>,
    mut pictures: Local<crate::effects::EffectPictures>,
    rigs: Query<&Transform, (With<CameraRig>, Without<Sprite>)>,
    mut drawn: Local<HashMap<InstanceId, (u32, Batch)>>,
    mut frame: Local<u32>,
) {
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let seconds = time.elapsed_secs_f64();
    pictures.refresh(Some(&mut images));
    *frame = frame.wrapping_add(1);
    let tree = engine.tree.borrow();
    for beam in beams(&tree) {
        if beam.from.distance_squared(beam.to) < 1e-6 && !beam.curved() {
            continue;
        }
        let picture = match beam.texture.as_deref().map(|t| pictures.get(t)) {
            Some(crate::pictures::Got::Loading) => continue,
            Some(crate::pictures::Got::Ready(p)) => Some(p),
            _ => None,
        };
        // Positive speeds run the picture from Attachment0 towards Attachment1.
        let shift = if picture.is_some() { beam_scroll(beam.texture_speed, seconds) } else { 0.0 };
        let paint = Paint { picture, ..STRIP_PAINT };
        let (seen, batch) = drawn.entry(beam.id).or_default();
        *seen = *frame;
        let colour = strip_colour(beam.colour, 1.0 - beam.transparency);
        painter.draw(batch, Shape::Strip, &paint, &colour, |pieces| {
            for (left, right, along) in beam_strip(&beam, eye) {
                pieces.point(left, right, along - shift, 1.0);
            }
        });
    }
    forget_strips(&mut drawn, *frame, &mut painter);
}

fn forget_strips(drawn: &mut HashMap<InstanceId, (u32, Batch)>, frame: u32, painter: &mut Painter) {
    drawn.retain(|_, (seen, batch)| {
        if *seen != frame {
            batch.clear(&mut painter.commands);
        }
        *seen == frame
    });
}

/// How far away the sun, moon and stars are drawn: behind anything a map
/// holds, as the reference platform's sky is. The camera's depth reaches to infinity, so only
/// culling has to be told to keep them (see [`NoFrustumCulling`]).
pub(crate) const SKY_DISTANCE: f32 = 60_000.0;

/// The air of an Atmosphere, as the public API docs describe it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Air {
    pub colour: playlibre_instance::Color3,
    /// The colour away from the sun; it needs haze and glare to show.
    pub decay: playlibre_instance::Color3,
    /// How much is in the air (0 to 1), hiding what is far off.
    pub density: f32,
    /// 0 blends far things into the sky, 1 leaves them standing out from it.
    pub offset: f32,
    /// How hazy it is, above the horizon and into the distance (0 to 10).
    pub haze: f32,
    /// How much the air glows round the sun (0 to 10); it needs haze.
    pub glare: f32,
}

impl Air {
    pub fn of(tree: &InstanceTree, atmosphere: InstanceId) -> Self {
        let n = |p, d: f64| tree.get_number(atmosphere, p).unwrap_or(d) as f32;
        let grey = playlibre_instance::Color3::new(0.78, 0.78, 0.78);
        let colour = tree.get_color(atmosphere, Property::Color).unwrap_or(grey);
        let kept = |name: &str| match tree.get_extra(atmosphere, name) {
            Ok(Some(PropertyValue::Number(n))) => n as f32,
            _ => 0.0,
        };
        Self {
            colour,
            decay: match tree.get_extra(atmosphere, "Decay") {
                Ok(Some(PropertyValue::Color3(c))) => c,
                _ => playlibre_instance::Color3::from_rgb8(106, 112, 125),
            },
            density: n(Property::Density, 0.395).clamp(0.0, 1.0),
            offset: kept("Offset").clamp(0.0, 1.0),
            haze: n(Property::Haze, 0.0).clamp(0.0, 10.0),
            glare: kept("Glare").clamp(0.0, 10.0),
        }
    }

    /// The air of the tree's Lighting, if it holds an Atmosphere.
    fn in_lighting(tree: &InstanceTree) -> Option<Self> {
        let lighting = tree.service(ClassKind::Lighting)?;
        let id = tree.find_first_child_of_class(lighting, ClassKind::Atmosphere).ok().flatten()?;
        Some(Self::of(tree, id))
    }

    /// How fast it hides what is far off, per stud.
    pub fn thickness(&self) -> f32 {
        self.density * 0.004 + self.haze * 0.0015
    }

    /// How much of the sky at the horizon the haze covers.
    fn cover(&self) -> f32 {
        1.0 - (-0.35 * self.haze).exp()
    }

    /// How strongly the air glows round the sun, 0 to 1.
    pub fn glow(&self) -> f32 {
        self.glare / 10.0 * self.cover()
    }

    /// The air as it looks along `ahead`: the Decay colour takes over away
    /// from the sun, as far as there is haze and glare.
    pub fn towards(&self, ahead: Vec3, sun: Vec3) -> Self {
        let away = 0.5 - 0.5 * ahead.dot(sun);
        let k = away * (self.glare.min(1.0)) * self.cover();
        let mix = |a: f32, b: f32| a + (b - a) * k;
        let colour = playlibre_instance::Color3::new(
            mix(self.colour.r, self.decay.r),
            mix(self.colour.g, self.decay.g),
            mix(self.colour.b, self.decay.b),
        );
        Self { colour, ..*self }
    }

    /// Its colour lit by the sky: grey-white by day, a dim moonlit grey at
    /// night.
    pub fn lit(&self, daylight: f32) -> playlibre_instance::Color3 {
        let light = 0.3 + 0.7 * daylight;
        let tone = |c: f32, moon: f32| c * light * (1.0 + (moon - 1.0) * (1.0 - daylight));
        let moon = crate::view::MOONLIGHT;
        playlibre_instance::Color3::new(
            tone(self.colour.r, moon.x),
            tone(self.colour.g, moon.y),
            tone(self.colour.b, moon.z),
        )
    }

    /// The colour of the sky at the horizon behind this air.
    pub fn over(&self, horizon: Color, daylight: f32) -> Color {
        let c = self.lit(daylight);
        horizon.to_srgba().mix(&Srgba::rgb(c.r, c.g, c.b), self.cover()).into()
    }
}

/// What the sky draws at the current time of day.
#[derive(Debug, Clone, PartialEq)]
pub struct SkyLook {
    /// Which way the sun is, and its width in degrees (None when hidden or set).
    pub sun: Option<(Vec3, f32)>,
    /// Which way the moon is, and its width in degrees.
    pub moon: Option<(Vec3, f32)>,
    /// How many stars, and how bright they are (0 by day, 1 at night).
    pub stars: (u32, f32),
    /// The sky's colour straight up and at the horizon, and how strong the
    /// sunrise or sunset glow is on the sun's side.
    pub zenith: Color,
    pub horizon: Color,
    pub glow: f32,
    /// Which way the sun is, even when it isn't drawn.
    pub sun_dir: Vec3,
    /// How far into the day it is: 0 at night, 1 by day.
    pub daylight: f32,
    /// The air, when the place has an Atmosphere.
    pub air: Option<Air>,
    /// The game's own pictures of the sun and moon, drawn instead of the
    /// built-in ones (see [`crate::sky_pictures`]).
    pub sun_picture: Option<String>,
    pub moon_picture: Option<String>,
}

/// The sky the tree asks for: the first Sky in Lighting, or the default
/// sky (sun, moon and 3,000 stars) when there is none, as the reference
/// platform draws.
pub fn sky_look(tree: &InstanceTree) -> Option<SkyLook> {
    let lighting = tree.service(ClassKind::Lighting)?;
    let sky = tree.find_first_child_of_class(lighting, ClassKind::Sky).ok().flatten();
    let n = |p, d: f64| sky.and_then(|s| tree.get_number(s, p)).unwrap_or(d) as f32;
    let clock = tree.get_number(lighting, Property::ClockTime).unwrap_or(14.0) as f32;
    let brightness = tree.get_number(lighting, Property::Brightness).unwrap_or(2.0) as f32;
    // The same path as the light in `view::sky_at`; the moon is opposite.
    let sun_dir = crate::view::sun_direction(clock);
    let shown = sky.and_then(|s| tree.get_bool(s, Property::CelestialBodiesShown)) != Some(false);
    let up = |dir: Vec3, size: f32| (shown && dir.y > -0.1 && size > 0.0).then_some((dir, size.min(60.0)));
    let night = (1.0 - (sun_dir.y * 4.0 + 0.6)).clamp(0.0, 1.0);
    let colours = crate::view::sky_at(clock, brightness);
    Some(SkyLook {
        sun: up(sun_dir, n(Property::SunAngularSize, 21.0)),
        moon: up(-sun_dir, n(Property::MoonAngularSize, 11.0)),
        stars: (n(Property::StarCount, 3000.0).clamp(0.0, 10_000.0) as u32, night),
        zenith: colours.zenith,
        horizon: colours.horizon,
        glow: colours.glow,
        sun_dir,
        daylight: colours.daylight,
        air: Air::in_lighting(tree),
        sun_picture: sky
            .and_then(|s| crate::sky_pictures::body_picture(tree, s, crate::sky_pictures::Body::Sun)),
        moon_picture: sky
            .and_then(|s| crate::sky_pictures::body_picture(tree, s, crate::sky_pictures::Body::Moon)),
    })
}

/// A repeatable random number in 0..1 for star `i` (the same every time).
fn star_noise(i: u32, salt: u32) -> f32 {
    let mut h = i.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 0x100_0000 as f32
}

/// Where the stars sit: `count` points scattered at random over the upper
/// sky (unit directions), the same every time. Evenly spaced stars read as
/// a grid of dots, so each one is placed at random.
pub fn star_directions(count: u32) -> Vec<Vec3> {
    (0..count)
        .map(|i| {
            // Uniform over the top half of a sphere, dipping a little below the horizon.
            let y = 1.0 - star_noise(i, 1) * 1.1;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let a = star_noise(i, 2) * std::f32::consts::TAU;
            Vec3::new(r * a.cos(), y, r * a.sin())
        })
        .collect()
}

/// How bright and what colour star `i` shows: most are faint, a few
/// shine, and some lean blue or warm, as real stars do. Stars low in the
/// sky fade into the horizon's haze.
pub fn star_colour(i: u32, dir: Vec3) -> [f32; 4] {
    let shine = star_noise(i, 4);
    let brightness = 0.25 + 0.75 * shine * shine * shine;
    let hue = star_noise(i, 5);
    let (r, g, b) = if hue < 0.2 {
        (0.75, 0.85, 1.0)
    } else if hue > 0.9 {
        (1.0, 0.88, 0.7)
    } else {
        (1.0, 1.0, 1.0)
    };
    let haze = ((dir.y + 0.05) / 0.3).clamp(0.0, 1.0);
    [r, g, b, brightness * haze]
}

fn star_mesh(count: u32) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let mut positions = Vec::new();
    let mut colours = Vec::new();
    let mut indices = Vec::new();
    for (i, dir) in star_directions(count).into_iter().enumerate() {
        let centre = dir * SKY_DISTANCE;
        let side = dir.any_orthonormal_vector();
        let other = dir.cross(side);
        // Mostly tiny points (about a pixel), with a few brighter, bigger ones.
        let big = star_noise(i as u32, 3);
        let size = SKY_DISTANCE * (0.0008 + big * big * big * big * 0.0014);
        let colour = star_colour(i as u32, dir);
        let base = positions.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            positions.push((centre + (side * a + other * b) * size).to_array());
            colours.push(colour);
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colours)
        .with_inserted_indices(Indices::U32(indices))
}

/// The sunrise and sunset glow on the horizon.
const GLOW: LinearRgba = LinearRgba { red: 1.0, green: 0.33, blue: 0.1, alpha: 1.0 };

/// The sky's colour looking along `dir`: the horizon colour in a band
/// round the edge, thinning into the zenith colour overhead, and a little
/// darker below the horizon. At sunrise and sunset the band glows orange
/// on the sun's side.
pub fn dome_colour(look: &DomeLook, dir: Vec3) -> LinearRgba {
    let towards = Vec2::new(dir.x, dir.z)
        .normalize_or_zero()
        .dot(Vec2::new(look.sun.x, look.sun.z).normalize_or_zero());
    let glow = look.glow * ((towards + 1.0) / 2.0).powi(3);
    let mut horizon = look.horizon.mix(&GLOW, glow * 0.8);
    let mut band = 5.0 + (glow * 6.0).floor();
    let mut shine = 0.0;
    if let Some(air) = look.air.filter(|a| a.haze > 0.0) {
        let there = air.towards(dir, look.sun);
        horizon = there.over(horizon.into(), look.daylight).to_linear();
        // The more haze, the higher up the sky it reaches.
        band /= 1.0 + air.haze * 0.2;
        shine = air.glow() * look.daylight * dir.dot(look.sun).max(0.0).powf(crate::view::GLARE_WIDTH);
    }
    let sky = if dir.y >= 0.0 {
        // Thin glow, wider haze: the band is a few degrees deep.
        horizon.mix(&look.zenith, 1.0 - (1.0 - dir.y).powf(band))
    } else {
        horizon.mix(&(horizon * 0.55), (-dir.y * 3.0).min(1.0))
    };
    LinearRgba { alpha: 1.0, ..sky + LinearRgba::rgb(1.0, 0.9, 0.72) * shine }
}

/// What the dome is coloured from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DomeLook {
    pub zenith: LinearRgba,
    pub horizon: LinearRgba,
    pub glow: f32,
    pub sun: Vec3,
    pub daylight: f32,
    pub air: Option<Air>,
}

impl DomeLook {
    fn of(look: &SkyLook) -> Self {
        Self {
            zenith: look.zenith.to_linear(),
            horizon: look.horizon.to_linear(),
            glow: look.glow,
            sun: look.sun_dir,
            daylight: look.daylight,
            air: look.air,
        }
    }

    /// Whether the dome needs repainting to look like `other`.
    fn moved(&self, other: &Self) -> bool {
        let d = |a: LinearRgba, b: LinearRgba| {
            (a.red - b.red).abs().max((a.green - b.green).abs()).max((a.blue - b.blue).abs())
        };
        d(self.zenith, other.zenith) > 1.0 / 1024.0
            || d(self.horizon, other.horizon) > 1.0 / 1024.0
            || (self.glow - other.glow).abs() > 0.01
            || self.air != other.air
            || (self.air.is_some() && (self.daylight - other.daylight).abs() > 1.0 / 256.0)
            || ((self.glow > 0.0 || self.air.is_some_and(|a| a.glare > 0.0))
                && self.sun.angle_between(other.sun) > 0.02)
    }
}

/// How far the sky dome is: past every corner of a skybox (see
/// [`crate::sky_pictures`]), so a game's skybox is drawn over it.
const DOME_DISTANCE: f32 = SKY_DISTANCE * 2.0;
pub(crate) const DOME_BIAS: f32 = -SKY_DISTANCE * 4.0;

/// How many rings and slices the sky dome has.
const DOME_RINGS: u32 = 24;
const DOME_SLICES: u32 = 32;

/// The ring heights of the dome: crowded near the horizon, where its
/// colour changes fastest.
fn dome_heights() -> Vec<f32> {
    (0..=DOME_RINGS)
        .map(|r| {
            let t = r as f32 / DOME_RINGS as f32 * 2.0 - 1.0;
            t * t.abs()
        })
        .collect()
}

fn dome_directions() -> Vec<Vec3> {
    let mut out = Vec::new();
    for y in dome_heights() {
        let r = (1.0 - y * y).max(0.0).sqrt();
        for s in 0..=DOME_SLICES {
            let a = s as f32 / DOME_SLICES as f32 * std::f32::consts::TAU;
            out.push(Vec3::new(r * a.cos(), y, r * a.sin()));
        }
    }
    out
}

fn dome_colours(look: &DomeLook) -> Vec<[f32; 4]> {
    dome_directions().into_iter().map(|d| dome_colour(look, d).with_alpha(1.0).to_f32_array()).collect()
}

fn dome_mesh(look: &DomeLook) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let positions: Vec<[f32; 3]> = dome_directions().into_iter().map(|d| d.to_array()).collect();
    let mut indices = Vec::new();
    let row = DOME_SLICES + 1;
    for r in 0..DOME_RINGS {
        for s in 0..DOME_SLICES {
            let (a, b) = (r * row + s, (r + 1) * row + s);
            indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, dome_colours(look))
        .with_inserted_indices(Indices::U32(indices))
}

/// A picture of the moon, drawn here: a pale disc with darker seas and a
/// few craters, soft at the edge.
pub fn moon_image(size: u32) -> Image {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    // Seas and craters: (x, y, radius, darkness), in disc units.
    let seas =
        [(-0.25, -0.2, 0.32, 0.16), (0.2, -0.3, 0.22, 0.13), (0.1, 0.15, 0.3, 0.1), (-0.3, 0.3, 0.18, 0.08)];
    let craters =
        [(0.35, 0.45, 0.07), (-0.5, -0.05, 0.06), (0.05, -0.6, 0.05), (0.5, -0.1, 0.05), (-0.1, 0.55, 0.04)];
    for py in 0..size {
        for px in 0..size {
            let x = (px as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let y = (py as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let d = (x * x + y * y).sqrt() / 0.92;
            let edge = 1.5 / size as f32 * 2.0;
            let alpha = ((1.0 - d) / edge).clamp(0.0, 1.0);
            let mut shade = 0.95 - 0.08 * d * d;
            for (sx, sy, r, dark) in seas {
                let k = 1.0 - (((x - sx).powi(2) + (y - sy).powi(2)).sqrt() / r);
                shade -= dark * k.clamp(0.0, 1.0).sqrt();
            }
            for (cx, cy, r) in craters {
                let k = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / r;
                if k < 1.0 {
                    // A dark floor with a bright rim.
                    shade += if k > 0.75 { 0.06 } else { -0.07 };
                }
            }
            let grain = star_noise(py * size + px, 9) * 0.04;
            let v = ((shade - grain).clamp(0.0, 1.0) * 255.0) as u8;
            let b = ((shade - grain + 0.03).clamp(0.0, 1.0) * 255.0) as u8;
            data.extend([v, v, b, (alpha * 255.0) as u8]);
        }
    }
    picture(size, data)
}

/// A soft round glow, brightest in the middle, for the halo round the sun
/// and the moon.
pub fn glow_image(size: u32) -> Image {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let x = (px as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let y = (py as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let d = (x * x + y * y).sqrt().min(1.0);
            let a = (1.0 - d).powf(2.2);
            data.extend([255, 255, 255, (a * 255.0) as u8]);
        }
    }
    picture(size, data)
}

fn picture(size: u32, data: Vec<u8>) -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
    Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn glow_material(colour: Color, alpha: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: colour.with_alpha(alpha),
        emissive: LinearRgba::from(colour) * 2.0,
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        fog_enabled: false,
        cull_mode: None,
        depth_bias: -SKY_DISTANCE * 0.7,
        ..default()
    }
}

fn picture_material(colour: Color, picture: Handle<Image>) -> StandardMaterial {
    StandardMaterial { base_color_texture: Some(picture), ..glow_material(colour, colour.alpha()) }
}

#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
enum SkyPiece {
    Dome,
    Sun,
    SunGlow,
    Moon,
    MoonGlow,
    Stars,
}

impl SkyPiece {
    const BODIES: [SkyPiece; 4] = [SkyPiece::Sun, SkyPiece::SunGlow, SkyPiece::Moon, SkyPiece::MoonGlow];
}

#[derive(Default)]
struct SkyState {
    stars: Option<(u32, Handle<Mesh>)>,
    brightness: f32,
    dome: Option<(Handle<Mesh>, DomeLook)>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_sky(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    part_meshes: Option<Res<PartMeshes>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    rigs: Query<&Transform, (With<CameraRig>, Without<SkyPiece>)>,
    mut pieces: Query<(
        Entity,
        &SkyPiece,
        &mut Transform,
        &mut Visibility,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut state: Local<SkyState>,
) {
    let Some(part_meshes) = part_meshes else { return };
    let look = sky_look(&engine.tree.borrow());
    let Some(look) = look else {
        for (entity, ..) in &pieces {
            commands.entity(entity).despawn();
        }
        state.stars = None;
        state.dome = None;
        return;
    };
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let star_count = look.stars.0;
    if state.stars.as_ref().map(|(n, _)| *n) != Some(star_count) {
        for (entity, piece, ..) in &pieces {
            if *piece == SkyPiece::Stars {
                commands.entity(entity).despawn();
            }
        }
        let mesh = meshes.add(star_mesh(star_count));
        commands.spawn((
            SkyPiece::Stars,
            Mesh3d(mesh.clone()),
            // Sorted as far off, so clouds are drawn over the stars.
            MeshMaterial3d(
                materials
                    .add(StandardMaterial { depth_bias: SKY_DISTANCE, ..glow_material(Color::WHITE, 0.0) }),
            ),
            Transform::from_translation(eye),
            bevy::light::NotShadowCaster,
            NoFrustumCulling,
        ));
        state.stars = Some((star_count, mesh));
        state.brightness = -1.0;
    }
    // The sky itself: a dome round the camera, behind the stars.
    let dome = DomeLook::of(&look);
    match &state.dome {
        None => {
            let mesh = meshes.add(dome_mesh(&dome));
            commands.spawn((
                SkyPiece::Dome,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::WHITE,
                    unlit: true,
                    fog_enabled: false,
                    cull_mode: None,
                    alpha_mode: AlphaMode::Blend,
                    depth_bias: DOME_BIAS,
                    ..default()
                })),
                Transform::from_translation(eye).with_scale(Vec3::splat(DOME_DISTANCE)),
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
                NoFrustumCulling,
            ));
            state.dome = Some((mesh, dome));
        }
        Some((mesh, shown)) => {
            if shown.moved(&dome) {
                if let Some(mut m) = meshes.get_mut(mesh) {
                    m.insert_attribute(Mesh::ATTRIBUTE_COLOR, dome_colours(&dome));
                }
                let mesh = mesh.clone();
                state.dome = Some((mesh, dome));
            }
        }
    }
    let mut have = [false; 4];
    for (_, piece, mut transform, mut visibility, handle) in &mut pieces {
        let (body, slot, scale) = match piece {
            SkyPiece::Dome => {
                transform.translation = eye;
                continue;
            }
            // A game's own picture of the sun or moon replaces both the
            // built-in one and its glow.
            SkyPiece::Sun => (look.sun.filter(|_| look.sun_picture.is_none()), 0, 1.0),
            SkyPiece::SunGlow => (look.sun.filter(|_| look.sun_picture.is_none()), 1, 4.0),
            SkyPiece::Moon => (look.moon.filter(|_| look.moon_picture.is_none()), 2, 1.0),
            SkyPiece::MoonGlow => (look.moon.filter(|_| look.moon_picture.is_none()), 3, 3.5),
            SkyPiece::Stars => {
                transform.translation = eye;
                if (state.brightness - look.stars.1).abs() > 0.01 {
                    state.brightness = look.stars.1;
                    if let Some(mut m) = materials.get_mut(&handle.0) {
                        m.base_color = Color::WHITE.with_alpha(look.stars.1);
                    }
                }
                visibility.set_if_neq(if look.stars.1 > 0.01 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                });
                continue;
            }
        };
        have[slot] = true;
        match body {
            Some((dir, degrees)) => {
                let width = 2.0 * SKY_DISTANCE * (degrees.to_radians() / 2.0).tan() * 0.4 * scale;
                let centre = eye + dir * SKY_DISTANCE * if scale > 1.0 { 1.05 } else { 1.0 };
                // Face the camera (the sun is a ball, so it needn't).
                let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
                *transform =
                    Transform::from_translation(centre).looking_to(-dir, up).with_scale(Vec3::splat(width));
                visibility.set_if_neq(Visibility::Inherited);
            }
            None => {
                visibility.set_if_neq(Visibility::Hidden);
            }
        }
    }
    if have.iter().all(|h| *h) {
        return;
    }
    let glow = images.add(glow_image(64));
    for (slot, piece) in SkyPiece::BODIES.into_iter().enumerate() {
        if have[slot] {
            continue;
        }
        let (mesh, material) = match piece {
            SkyPiece::Sun => (part_meshes.ball.clone(), glow_material(Color::srgb(1.0, 0.95, 0.75), 1.0)),
            SkyPiece::SunGlow => {
                (part_meshes.quad.clone(), picture_material(Color::srgba(1.0, 0.85, 0.6, 0.45), glow.clone()))
            }
            SkyPiece::Moon => (
                part_meshes.quad.clone(),
                picture_material(Color::srgb(0.95, 0.96, 1.0), images.add(moon_image(128))),
            ),
            _ => (part_meshes.quad.clone(), picture_material(Color::srgba(0.7, 0.8, 1.0, 0.3), glow.clone())),
        };
        commands.spawn((
            piece,
            Mesh3d(mesh),
            MeshMaterial3d(materials.add(material)),
            Transform::from_translation(eye + Vec3::Y * SKY_DISTANCE),
            Visibility::Hidden,
            bevy::light::NotShadowCaster,
            NoFrustumCulling,
        ));
    }
}

/// The trail a pair of attachments leaves: where they were, and when.
#[derive(Debug, Default, Clone)]
pub struct TrailHistory {
    points: std::collections::VecDeque<(f32, Vec3, Vec3)>,
}

const TRAIL_STEP: f32 = 1.0 / 90.0;

impl TrailHistory {
    /// Notes where the attachments are at `time`, and forgets what is older
    /// than `lifetime`. A point is only added once they've moved a little.
    pub fn record(&mut self, time: f32, a: Vec3, b: Vec3, lifetime: f32) {
        let moved = self.points.back().is_none_or(|(_, pa, pb)| pa.distance(a) + pb.distance(b) > 0.1);
        if moved {
            let n = self.points.len();
            if n >= 2 && time - self.points[n - 2].0 < TRAIL_STEP {
                self.points.pop_back();
            }
            self.points.push_back((time, a, b));
        } else if let Some(last) = self.points.back_mut() {
            // Still standing: the newest end stays fresh.
            last.0 = time;
        }
        while self.points.front().is_some_and(|(t, ..)| time - *t > lifetime) {
            self.points.pop_front();
        }
    }

    /// The strip's corners, oldest first, with how faded each pair is
    /// (0 is new, 1 is about to vanish).
    pub fn strip(&self, time: f32, lifetime: f32) -> impl ExactSizeIterator<Item = (Vec3, Vec3, f32)> {
        self.points.iter().map(move |(t, a, b)| (*a, *b, ((time - t) / lifetime.max(1e-3)).clamp(0.0, 1.0)))
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }
}

fn sync_trails(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut painter: Painter,
    mut histories: Local<HashMap<InstanceId, TrailHistory>>,
    mut drawn: Local<HashMap<InstanceId, (u32, Batch)>>,
    mut frame: Local<u32>,
) {
    let now = time.elapsed_secs();
    *frame = frame.wrapping_add(1);
    let tree = engine.tree.borrow();
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::Trail) {
        let point = |p| {
            tree.get_ref(id, p)
                .and_then(|a| crate::movers::attachment_world(&tree, a))
                .map(|(v, _)| to_bevy(v))
        };
        let (Some(a), Some(b)) = (point(Property::Attachment0), point(Property::Attachment1)) else {
            continue;
        };
        let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
        let lifetime = n(Property::TrailLifetime, 2.0).max(0.01);
        let history = histories.entry(id).or_default();
        if tree.get_bool(id, Property::Enabled) == Some(false) {
            history.clear();
            continue;
        }
        history.record(now, a, b, lifetime);
        let colour = tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE);
        let colour = strip_colour(colour, 1.0 - n(Property::Transparency, 0.0).clamp(0.0, 1.0));
        let (seen, batch) = drawn.entry(id).or_default();
        *seen = *frame;
        painter.draw(batch, Shape::Strip, &STRIP_PAINT, &colour, |pieces| {
            for (a, b, age) in history.strip(now, lifetime) {
                pieces.point(a, b, 0.0, 1.0 - age);
            }
        });
    }
    histories.retain(|id, _| tree.class(*id) == Ok(ClassKind::Trail));
    forget_strips(&mut drawn, *frame, &mut painter);
}
