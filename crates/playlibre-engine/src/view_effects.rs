//! Drawing the look classes: bloom and colour correction (in Lighting or
//! the camera), selection boxes and beams. Atmosphere is drawn with the
//! fog, in `view::update_lighting`.

use std::collections::HashMap;

use bevy::camera::visibility::NoFrustumCulling;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::post_process::dof::{DepthOfField, DepthOfFieldMode};
use bevy::prelude::*;
use bevy::render::view::ColorGrading;
use playlibre_instance::geometry::Region;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::sprites::{Batch, Colours, Paint, Painter, Shape, Sprite, pack_point};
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
    crate::sky::build(app);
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
                && tree.extra_bool(*c, "Enabled") != Some(false)
        })
}

/// The tone mapping the tree asks for: Retro on a ColorGradingEffect is
/// the older, harsher look.
pub fn tonemapping(tree: &InstanceTree) -> Tonemapping {
    let retro = grading_effect(tree).is_some_and(|id| tree.extra_number(id, "TonemapperPreset") == Some(1.0));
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
    effects(tree, class).into_iter().filter(|id| tree.extra_bool(*id, "Enabled") != Some(false)).collect()
}

/// How many pixels wide full blur is, in a view 1080 pixels high.
const FULL_BLUR: f32 = 32.0;

/// What is blurred: things nearer than `from` and farther than `to` studs,
/// and how many pixels wide the blur gets there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurLook {
    pub from: f32,
    pub to: f32,
    pub near: f32,
    pub far: f32,
    pub widest: f32,
}

const PHONE_BLUR: f32 = 16.0;

pub fn blur_look(tree: &InstanceTree) -> Option<BlurLook> {
    let blur = kept_effects(tree, ClassKind::BlurEffect)
        .iter()
        .map(|id| kept_number(tree, *id, "Size", 24.0).clamp(0.0, 56.0))
        .fold(0.0, f32::max);
    if blur >= 0.5 {
        return Some(BlurLook { from: 0.0, to: 0.0, near: 0.0, far: blur * 100.0, widest: blur });
    }
    let id = *kept_effects(tree, ClassKind::DepthOfFieldEffect).first()?;
    let focus = kept_number(tree, id, "FocusDistance", 0.05).clamp(0.0, 200.0);
    // Nothing is blurred this far to both sides of the focus.
    let radius = kept_number(tree, id, "InFocusRadius", 10.0).clamp(0.0, 50.0);
    let far = FULL_BLUR * kept_number(tree, id, "FarIntensity", 0.75).clamp(0.0, 1.0);
    let near = FULL_BLUR * kept_number(tree, id, "NearIntensity", 0.75).clamp(0.0, 1.0);
    let widest = far.max(near);
    if widest < 0.5 {
        return None;
    }
    Some(BlurLook { from: (focus - radius).max(0.0), to: focus + radius, near, far, widest })
}

fn depth_of_field(look: BlurLook) -> DepthOfField {
    DepthOfField {
        mode: DepthOfFieldMode::Gaussian,
        sharp_from: look.from,
        sharp_to: look.to,
        near_blur: look.near,
        far_blur: look.far,
        max_circle_of_confusion_diameter: look.widest,
        max_depth: f32::INFINITY,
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
        (
            Entity,
            Option<&Bloom>,
            Option<&ColorGrading>,
            Option<&Tonemapping>,
            Option<&DepthOfField>,
            Has<CameraRig>,
        ),
        Or<(With<CameraRig>, With<crate::rehearse::Understudy>)>,
    >,
    mut shown: Local<Option<BloomLook>>,
    mut blurred: Local<Option<BlurLook>>,
    (quality, coming): (Option<Res<crate::view::GraphicsQuality>>, Option<Res<crate::rehearse::Rehearsing>>),
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    shared: Option<Res<crate::view::SharedMaterials>>,
    mut neon: Local<(u32, bool)>,
) {
    let tree = engine.tree.borrow();
    if neon.0.is_multiple_of(30) {
        neon.1 = shared.as_ref().is_none_or(|s| s.glows());
    }
    neon.0 = neon.0.wrapping_add(1);
    let glow = |quality: Option<&crate::view::GraphicsQuality>| {
        match bloom_look(&tree) {
            Some(look) if quality.is_none_or(|q| q.bloom()) => Some(look),
            _ => (neon.1 && quality.is_none_or(|q| q.neon_bloom())).then_some(NEON_BLOOM),
        }
        .filter(|_| glow_works(device.as_deref()))
    };
    let now = glow(quality.as_deref());
    let next = coming.as_ref().and_then(|c| c.0.as_ref()).map(|(quality, _)| glow(Some(quality)));
    let grade = grading(&tree);
    let tone = tonemapping(&tree);
    let lean = quality.as_deref().is_some_and(|q| q.lean());
    let blur = blur_look(&tree)
        .filter(|_| !cfg!(target_arch = "wasm32") && quality.as_deref().is_none_or(|q| q.screen_effects()))
        .map(|look| {
            let phone = quality.as_deref().is_some_and(|q| q.is_phone());
            BlurLook { widest: if phone { look.widest.min(PHONE_BLUR) } else { look.widest }, ..look }
        });
    for (entity, bloom, current, current_tone, dof, rig) in &cameras {
        let wanted = if rig { now } else { next.unwrap_or(now) };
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
        if (rig && wanted != *shown) || (wanted.is_some() != bloom.is_some()) {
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
                        max_mip_dimension: if lean { 128 } else { 256 },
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
    *shown = now;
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
    tree.extra_number(id, key).map_or(default, |n| n as f32)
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
        if tree.extra_bool(id, "Visible") == Some(false) {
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
    /// Colour and opacity from Attachment0 (0) to Attachment1 (1).
    pub colours: Vec<(f32, Vec3)>,
    pub opacity: Vec<(f32, f32)>,
    pub brightness: f32,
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
        self.points_within(1000)
    }

    pub fn points_within(&self, most: u32) -> Vec<(f32, Vec3)> {
        let pieces =
            if self.curved() || self.shaded() { self.segments.clamp(1, 1000).min(most.max(1)) } else { 1 };
        (0..=pieces)
            .map(|i| {
                let t = i as f32 / pieces as f32;
                (t, self.at(t))
            })
            .collect()
    }

    /// Whether its colour or opacity changes along it.
    pub fn shaded(&self) -> bool {
        self.colours.len() > 2
            || self.opacity.len() > 2
            || self.colours.windows(2).any(|w| w[0].1 != w[1].1)
            || self.opacity.windows(2).any(|w| w[0].1 != w[1].1)
    }

    /// Its colour and opacity `t` (0 to 1) along it.
    pub fn colour_at(&self, t: f32) -> LinearRgba {
        let c = crate::effects::sample_colour(&self.colours, t);
        let c = LinearRgba::from(Color::srgb(c.x, c.y, c.z));
        LinearRgba { alpha: crate::effects::sample_number(&self.opacity, t).clamp(0.0, 1.0), ..c }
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
        let kept = |name, d: f32| tree.extra_finite(id, name).map_or(d, |v| v as f32);
        let (width0, width1) = (n(Property::Width0, 1.0).max(0.0), n(Property::Width1, 1.0).max(0.0));
        let texture =
            tree.extra_text(id, "Texture").map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
        let colour = tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE);
        let transparency = n(Property::Transparency, 0.0).clamp(0.0, 1.0);
        let glow = n(Property::LightEmission, 0.0).clamp(0.0, 1.0);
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
            colour,
            transparency,
            glow,
            colours: crate::effects::colour_curve(tree, id, "Color", Vec3::new(colour.r, colour.g, colour.b)),
            opacity: crate::effects::number_curve(tree, id, "Transparency", transparency)
                .into_iter()
                .map(|(t, v)| (t, 1.0 - v.clamp(0.0, 1.0)))
                .collect(),
            brightness: crate::effects::brightness(tree, id),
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
    beam_strip_within(beam, eye, 1000).into_iter().map(|(l, r, along, _)| (l, r, along)).collect()
}

pub fn beam_strip_within(beam: &BeamShape, eye: Vec3, most: u32) -> Vec<(Vec3, Vec3, f32, f32)> {
    let points = beam.points_within(most);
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
        strip.push((at + side * half, at - side * half, total, t));
    }
    let total = total.max(1e-4);
    let repeats = beam.repeats(total);
    for point in &mut strip {
        point.2 *= repeats / total;
    }
    strip
}

const STRIP_PAINT: Paint = Paint {
    picture: None,
    emissive: LinearRgba::BLACK,
    unlit: true,
    opaque: false,
    two_sided: true,
    additive: false,
    shadowed: true,
};

pub fn lean_pieces(away: f32) -> u32 {
    (320.0 / away.max(1.0)).ceil().clamp(2.0, 16.0) as u32
}

fn beam_bounds(beam: &BeamShape) -> (Vec3, f32) {
    let ends = [beam.from, beam.bend0, beam.bend1, beam.to];
    let middle = ends.iter().sum::<Vec3>() / 4.0;
    let reach = ends.iter().map(|p| p.distance(middle)).fold(0.0, f32::max);
    (middle, reach + beam.width0.max(beam.width1) / 2.0 + beam.z_offset.abs())
}

pub fn out_of_sight(middle: Vec3, reach: f32, eye: Vec3, ahead: Vec3, far: f32) -> bool {
    let to = middle - eye;
    to.length() - reach > far || to.dot(ahead) < -reach
}

/// What a strip's colours are scaled by: its brightness, white.
fn strip_scale(brightness: f32) -> Colours<1> {
    let b = brightness.max(1e-3);
    Colours::new([Color::linear_rgb(b, b, b)])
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
    quality: Option<Res<crate::view::GraphicsQuality>>,
    mut drawn: Local<HashMap<InstanceId, (u32, Batch)>>,
    mut frame: Local<u32>,
) {
    let rig = rigs.iter().next();
    let eye = rig.map_or(Vec3::ZERO, |t| t.translation);
    let ahead = rig.map_or(Vec3::NEG_Z, |t| t.rotation * Vec3::NEG_Z);
    let lean = quality.as_ref().filter(|q| q.lean()).map(|q| q.particle_reach()).filter(|_| rig.is_some());
    let seconds = time.elapsed_secs_f64();
    pictures.refresh(Some(&mut images));
    *frame = frame.wrapping_add(1);
    let tree = engine.tree.borrow();
    for beam in beams(&tree) {
        if beam.from.distance_squared(beam.to) < 1e-6 && !beam.curved() {
            continue;
        }
        let most = match lean {
            Some(far) => {
                let (middle, reach) = beam_bounds(&beam);
                if out_of_sight(middle, reach, eye, ahead, far) {
                    continue;
                }
                lean_pieces((eye.distance(middle) - reach).max(0.0))
            }
            None => 1000,
        };
        let picture = match beam.texture.as_deref().map(|t| pictures.get(t)) {
            Some(crate::pictures::Got::Loading) => continue,
            Some(crate::pictures::Got::Ready(p)) => Some(p),
            _ => None,
        };
        // Positive speeds run the picture from Attachment0 towards Attachment1.
        let shift = if picture.is_some() { beam_scroll(beam.texture_speed, seconds) } else { 0.0 };
        let paint = Paint { picture, additive: beam.glow >= 0.5, ..STRIP_PAINT };
        let (seen, batch) = drawn.entry(beam.id).or_default();
        *seen = *frame;
        painter.draw(batch, Shape::Strip, &paint, &strip_scale(beam.brightness), |pieces| {
            for (left, right, along, t) in beam_strip_within(&beam, eye, most) {
                pieces.point(left, right, along - shift, pack_point(beam.colour_at(t)));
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
        let kept = |name: &str| tree.extra_number(atmosphere, name).map_or(0.0, |n| n as f32);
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
    pub(crate) fn cover(&self) -> f32 {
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
    /// Where the main light shines from, and its colour.
    pub light_dir: Vec3,
    pub light_colour: Color,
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
    let colours = crate::view::sky_now(tree);
    let sun_dir = colours.sun;
    let shown = sky.and_then(|s| tree.get_bool(s, Property::CelestialBodiesShown)) != Some(false);
    let up = |dir: Vec3, size: f32| (shown && dir.y > -0.1 && size > 0.0).then_some((dir, size.min(60.0)));
    let night = (1.0 - (sun_dir.y * 4.0 + 0.6)).clamp(0.0, 1.0);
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
        light_dir: colours.light_dir,
        light_colour: colours.light_colour,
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
    let mut have = [false; 4];
    for (_, piece, mut transform, mut visibility, handle) in &mut pieces {
        let (body, slot, scale) = match piece {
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

/// The trail a pair of attachments leaves: where they were, when, and how
/// far their middle had gone by then.
#[derive(Debug, Default, Clone)]
pub struct TrailHistory {
    points: std::collections::VecDeque<(f32, Vec3, Vec3, f32)>,
}

const TRAIL_STEP: f32 = 1.0 / 90.0;
pub const LEAN_TRAIL_STEP: f32 = 1.0 / 30.0;

impl TrailHistory {
    /// Notes where the attachments are at `time`, and forgets what is older
    /// than `lifetime`. A point is only added once they've moved a little.
    pub fn record(&mut self, time: f32, a: Vec3, b: Vec3, lifetime: f32) {
        self.record_within(time, a, b, lifetime, 0.05, 0.0);
    }

    /// As [`record`](Self::record), adding a point once the middle has
    /// moved `min` studs, and keeping at most `max` studs of trail (0 for
    /// no limit).
    pub fn record_within(&mut self, time: f32, a: Vec3, b: Vec3, lifetime: f32, min: f32, max: f32) {
        self.record_every(time, a, b, lifetime, min, max, TRAIL_STEP);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_every(
        &mut self,
        time: f32,
        a: Vec3,
        b: Vec3,
        lifetime: f32,
        min: f32,
        max: f32,
        step: f32,
    ) {
        let middle = (a + b) / 2.0;
        let gone = |(_, pa, pb, _): &(f32, Vec3, Vec3, f32)| ((*pa + *pb) / 2.0).distance(middle);
        let moved = self.points.back().is_none_or(|p| gone(p) > min.max(1e-3));
        if moved {
            let n = self.points.len();
            if n >= 2 && time - self.points[n - 2].0 < step {
                self.points.pop_back();
            }
            let run = self.points.back().map_or(0.0, |p| p.3 + gone(p));
            self.points.push_back((time, a, b, run));
        } else if let Some(last) = self.points.back_mut() {
            // Still standing: the newest end stays fresh.
            last.0 = time;
        }
        while self.points.front().is_some_and(|(t, ..)| time - *t > lifetime) {
            self.points.pop_front();
        }
        if max > 0.0
            && let Some(newest) = self.points.back().map(|p| p.3)
        {
            while self.points.len() > 2 && self.points.get(1).is_some_and(|p| newest - p.3 > max) {
                self.points.pop_front();
            }
        }
    }

    /// The strip's corners, oldest first, with how faded each pair is
    /// (0 is new, 1 is about to vanish).
    pub fn strip(&self, time: f32, lifetime: f32) -> impl ExactSizeIterator<Item = (Vec3, Vec3, f32)> {
        self.points
            .iter()
            .map(move |(t, a, b, _)| (*a, *b, ((time - t) / lifetime.max(1e-3)).clamp(0.0, 1.0)))
    }

    /// As [`strip`](Self::strip), with how far each pair's middle had
    /// gone since the trail began, in studs.
    pub fn strip_run(
        &self,
        time: f32,
        lifetime: f32,
    ) -> impl ExactSizeIterator<Item = (Vec3, Vec3, f32, f32)> {
        self.points
            .iter()
            .map(move |(t, a, b, run)| (*a, *b, ((time - t) / lifetime.max(1e-3)).clamp(0.0, 1.0), *run))
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    pub fn bounds(&self) -> Option<(Vec3, f32)> {
        let (low, high) = self.points.iter().fold(None, |acc: Option<(Vec3, Vec3)>, (_, a, b, _)| {
            let (lo, hi) = acc.unwrap_or((*a, *a));
            Some((lo.min(*a).min(*b), hi.max(*a).max(*b)))
        })?;
        Some(((low + high) / 2.0, low.distance(high) / 2.0))
    }
}

/// How a trail is drawn, from its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct TrailLook {
    pub lifetime: f32,
    pub colours: Vec<(f32, Vec3)>,
    pub opacity: Vec<(f32, f32)>,
    pub width: Vec<(f32, f32)>,
    pub brightness: f32,
    pub additive: bool,
    pub face_camera: bool,
    pub min_length: f32,
    pub max_length: f32,
    pub texture: Option<String>,
    pub texture_length: f32,
    pub texture_mode: BeamTextureMode,
}

pub fn trail_look(tree: &InstanceTree, id: InstanceId) -> TrailLook {
    let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
    let kept = |name, d: f32| tree.extra_finite(id, name).map_or(d, |v| v as f32);
    let colour = tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE);
    TrailLook {
        lifetime: n(Property::TrailLifetime, 2.0).max(0.01),
        colours: crate::effects::colour_curve(tree, id, "Color", Vec3::new(colour.r, colour.g, colour.b)),
        opacity: crate::effects::number_curve(tree, id, "Transparency", n(Property::Transparency, 0.0))
            .into_iter()
            .map(|(t, v)| (t, 1.0 - v.clamp(0.0, 1.0)))
            .collect(),
        width: crate::effects::number_curve(tree, id, "WidthScale", 1.0),
        brightness: crate::effects::brightness(tree, id),
        additive: n(Property::LightEmission, 0.0) >= 0.5,
        face_camera: tree.extra_bool(id, "FaceCamera") == Some(true),
        min_length: kept("MinLength", 0.1).max(0.0),
        max_length: kept("MaxLength", 0.0).max(0.0),
        texture: tree.extra_text(id, "Texture").map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned),
        texture_length: kept("TextureLength", 1.0).max(1e-3),
        texture_mode: match kept("TextureMode", 0.0) as i64 {
            1 => BeamTextureMode::Wrap,
            2 => BeamTextureMode::Static,
            _ => BeamTextureMode::Stretch,
        },
    }
}

impl TrailLook {
    /// Its colour and opacity `age` (0 to 1) through its life.
    pub fn colour_at(&self, age: f32) -> LinearRgba {
        let c = crate::effects::sample_colour(&self.colours, age);
        let c = LinearRgba::from(Color::srgb(c.x, c.y, c.z));
        LinearRgba { alpha: crate::effects::sample_number(&self.opacity, age).clamp(0.0, 1.0), ..c }
    }

    /// Where along the picture a pair is: `age` through its life, `back`
    /// studs behind the newest, `run` studs since the trail began.
    pub fn along(&self, age: f32, back: f32, run: f32) -> f32 {
        match self.texture_mode {
            BeamTextureMode::Stretch => age * self.texture_length,
            BeamTextureMode::Wrap => back / self.texture_length,
            BeamTextureMode::Static => -run / self.texture_length,
        }
    }
}

/// A trail's two edges at one point: as recorded, scaled about the middle
/// by `scale`, or turned to face `eye` along `heading` when it faces the camera.
pub fn trail_edges(a: Vec3, b: Vec3, scale: f32, heading: Vec3, eye: Option<Vec3>) -> (Vec3, Vec3) {
    let middle = (a + b) / 2.0;
    let half = (b - a) / 2.0 * scale;
    match eye {
        Some(eye) => {
            let side = heading.cross(eye - middle).normalize_or(half.normalize_or(Vec3::Y));
            let reach = half.length();
            (middle - side * reach, middle + side * reach)
        }
        None => (middle - half, middle + half),
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_trails(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut painter: Painter,
    mut images: ResMut<Assets<Image>>,
    mut pictures: Local<crate::effects::EffectPictures>,
    rigs: Query<&Transform, (With<CameraRig>, Without<Sprite>)>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    mut histories: Local<HashMap<InstanceId, TrailHistory>>,
    mut drawn: Local<HashMap<InstanceId, (u32, Batch)>>,
    mut frame: Local<u32>,
    mut corners: Local<Vec<(Vec3, Vec3, f32, f32)>>,
) {
    let now = time.elapsed_secs();
    let rig = rigs.iter().next();
    let eye = rig.map_or(Vec3::ZERO, |t| t.translation);
    let ahead = rig.map_or(Vec3::NEG_Z, |t| t.rotation * Vec3::NEG_Z);
    let lean = quality.as_ref().filter(|q| q.lean()).map(|q| q.particle_reach()).filter(|_| rig.is_some());
    let step = if lean.is_some() { LEAN_TRAIL_STEP } else { TRAIL_STEP };
    pictures.refresh(Some(&mut images));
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
        let history = histories.entry(id).or_default();
        if tree.get_bool(id, Property::Enabled) == Some(false) {
            history.clear();
            continue;
        }
        let look = trail_look(&tree, id);
        history.record_every(now, a, b, look.lifetime, look.min_length, look.max_length, step);
        if let Some(far) = lean
            && let Some((middle, reach)) = history.bounds()
            && out_of_sight(middle, reach, eye, ahead, far)
        {
            continue;
        }
        let picture = match look.texture.as_deref().map(|t| pictures.get(t)) {
            Some(crate::pictures::Got::Ready(p)) => Some(p),
            _ => None,
        };
        let textured = picture.is_some();
        let paint = Paint { picture, additive: look.additive, ..STRIP_PAINT };
        corners.clear();
        corners.extend(history.strip_run(now, look.lifetime));
        let count = corners.len();
        let (seen, batch) = drawn.entry(id).or_default();
        *seen = *frame;
        painter.draw(batch, Shape::Strip, &paint, &strip_scale(look.brightness), |pieces| {
            for i in 0..count {
                let (a, b, age, run) = corners[i];
                let back = corners[count - 1].3 - run;
                let mid = |k: usize| (corners[k].0 + corners[k].1) / 2.0;
                let heading = mid((i + 1).min(count - 1)) - mid(i.saturating_sub(1));
                let scale = crate::effects::sample_number(&look.width, age);
                let (left, right) = trail_edges(a, b, scale, heading, look.face_camera.then_some(eye));
                let along = if textured { look.along(age, back, run) } else { 0.0 };
                pieces.point(left, right, along, pack_point(look.colour_at(age)));
            }
        });
    }
    histories.retain(|id, _| tree.class(*id) == Ok(ClassKind::Trail));
    forget_strips(&mut drawn, *frame, &mut painter);
}
