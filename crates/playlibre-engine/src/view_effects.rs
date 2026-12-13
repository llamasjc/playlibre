//! Drawing the look classes: bloom and colour correction (in Lighting or
//! the camera), selection boxes and beams. Atmosphere is drawn with the
//! fog, in `view::update_lighting`.

use std::collections::HashMap;

use bevy::camera::visibility::NoFrustumCulling;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::prelude::*;
use bevy::render::view::ColorGrading;
use playlibre_instance::geometry::Region;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::view::{CameraRig, EngineSet, EngineState, PartMeshes, to_bevy};

pub(crate) fn build(app: &mut App) {
    app.init_resource::<ExposureFollows>();
    #[cfg(not(target_arch = "wasm32"))]
    app.add_plugins(bevy::post_process::auto_exposure::AutoExposurePlugin);
    app.add_systems(
        Update,
        (
            sync_screen_effects,
            #[cfg(not(target_arch = "wasm32"))]
            auto_exposure::sync,
            draw_selection_boxes,
            draw_handle_adornments,
            sync_beams,
            sync_sky,
            sync_trails,
        )
            .after(EngineSet::Sync),
    );
    crate::clouds::build(app);
    crate::colour_filter::build(app);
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

pub const NEON_BLOOM: BloomLook = BloomLook { intensity: 0.25, spread: 0.3, threshold: 1.2, additive: true };

/// The bloom the tree asks for, if any.
pub fn bloom_look(tree: &InstanceTree) -> Option<BloomLook> {
    let id = effect(tree, ClassKind::BloomEffect)?;
    let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
    Some(BloomLook {
        // A bloom of intensity 1 is a soft glow; 0 is none.
        intensity: (n(Property::BloomIntensity, 1.0) * 0.45).clamp(0.0, 1.0),
        spread: (n(Property::BloomSize, 24.0) / 56.0).clamp(0.0, 0.95),
        threshold: (n(Property::Threshold, 2.0) * 0.6).max(0.0),
        additive: true,
    })
}

pub fn base_grading() -> ColorGrading {
    let mut out = ColorGrading::default();
    out.global.post_saturation = 1.3;
    // Contrast pivots on mid grey in linear light, so any contrast in the
    // shadows pushes everything darker than a quarter grey to pure black:
    // night scenes and shaded sides lost all their colour. Only the
    // midtones and highlights get the extra punch.
    for section in [&mut out.midtones, &mut out.highlights] {
        section.contrast = 1.1;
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
    if retro { Tonemapping::ReinhardLuminance } else { Tonemapping::TonyMcMapface }
}

/// Whether the camera's exposure follows how bright the view is.
#[derive(Resource, Default)]
pub struct ExposureFollows(pub bool);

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
pub fn grading(tree: &InstanceTree) -> ColorGrading {
    let mut out = base_grading();
    let clock = tree
        .service(ClassKind::Lighting)
        .and_then(|l| tree.get_number(l, Property::ClockTime))
        .unwrap_or(14.0) as f32;
    let daylight = crate::view::sky_at(clock, 2.0).daylight;
    out.global.post_saturation = 1.0 + (out.global.post_saturation - 1.0) * daylight;
    let ids = effects(tree, ClassKind::ColorCorrectionEffect);
    if ids.is_empty() {
        return out;
    }
    let sum = |p| ids.iter().map(|id| tree.get_number(*id, p).unwrap_or(0.0) as f32).sum::<f32>();
    out.global.exposure = sum(Property::Brightness) * 2.0;
    out.global.post_saturation *= (1.0 + sum(Property::Saturation)).max(0.0);
    let contrast = (1.0 + sum(Property::Contrast)).max(0.0);
    for section in [&mut out.midtones, &mut out.highlights] {
        section.contrast *= contrast;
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

#[allow(clippy::type_complexity)]
fn sync_screen_effects(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    cameras: Query<(Entity, Option<&Bloom>, Option<&ColorGrading>, Option<&Tonemapping>), With<CameraRig>>,
    mut shown: Local<Option<BloomLook>>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
) {
    let tree = engine.tree.borrow();
    let wanted = match bloom_look(&tree) {
        Some(look) if quality.as_ref().is_none_or(|q| q.bloom()) => Some(look),
        _ => quality.as_ref().is_none_or(|q| q.neon_bloom()).then_some(NEON_BLOOM),
    };
    let grade = grading(&tree);
    let tone = tonemapping(&tree);
    for (entity, bloom, current, current_tone) in &cameras {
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
}

#[cfg(not(target_arch = "wasm32"))]
mod auto_exposure {
    use bevy::curve::cubic_splines::LinearSpline;
    use bevy::post_process::auto_exposure::{AutoExposure, AutoExposureCompensationCurve};
    use bevy::prelude::*;
    use bevy::render::render_resource::DownlevelFlags;
    use bevy::render::renderer::RenderAdapter;

    use crate::view::{CameraRig, EngineState, GraphicsQuality};

    /// How bright a scene in daylight meters, in stops: the exposure is
    /// left as it is there.
    pub const MIDDLE: f32 = -0.5;
    /// How far the exposure moves for a dark scene and for a bright one.
    pub const BRIGHTEN: f32 = 2.0;
    pub const DARKEN: f32 = 1.5;

    pub fn curve(compensation: f32) -> AutoExposureCompensationCurve {
        let low = MIDDLE - BRIGHTEN;
        let high = MIDDLE + DARKEN;
        AutoExposureCompensationCurve::from_curve(LinearSpline::new([
            vec2(low, MIDDLE + compensation),
            vec2(high, MIDDLE + compensation),
        ]))
        .unwrap_or_default()
    }

    pub fn settings(curve: Handle<AutoExposureCompensationCurve>) -> AutoExposure {
        AutoExposure {
            range: MIDDLE - BRIGHTEN..=MIDDLE + DARKEN,
            speed_brighten: 1.0,
            speed_darken: 2.0,
            compensation_curve: curve,
            ..default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync(
        engine: NonSend<EngineState>,
        mut commands: Commands,
        cameras: Query<(Entity, Has<AutoExposure>), With<CameraRig>>,
        mut curves: ResMut<Assets<AutoExposureCompensationCurve>>,
        mut shown: Local<Option<(f32, Handle<AutoExposureCompensationCurve>)>>,
        quality: Option<Res<GraphicsQuality>>,
        adapter: Option<Res<RenderAdapter>>,
        mut follows: ResMut<super::ExposureFollows>,
    ) {
        let compute = adapter
            .is_some_and(|a| a.get_downlevel_capabilities().flags.contains(DownlevelFlags::COMPUTE_SHADERS));
        let on = compute && quality.as_ref().is_some_and(|q| q.auto_exposure());
        if follows.0 != on {
            follows.0 = on;
        }
        let compensation = super::exposure_compensation(&engine.tree.borrow());
        let changed = shown.as_ref().is_none_or(|(c, _)| *c != compensation);
        if on && changed {
            *shown = Some((compensation, curves.add(curve(compensation))));
        }
        for (entity, has) in &cameras {
            match (&*shown, on) {
                (Some((_, handle)), true) if changed || !has => {
                    commands.entity(entity).insert(settings(handle.clone()));
                }
                (_, false) if has => {
                    commands.entity(entity).remove::<AutoExposure>();
                }
                _ => {}
            }
        }
    }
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

#[derive(Component)]
struct BeamLink(InstanceId, (playlibre_instance::Color3, u32, u32));

/// Each enabled beam: where it runs from and to, its widths, colour,
/// transparency and glow.
pub struct BeamShape {
    pub id: InstanceId,
    pub from: Vec3,
    pub to: Vec3,
    pub width: f32,
    pub colour: playlibre_instance::Color3,
    pub transparency: f32,
    pub glow: f32,
}

pub fn beams(tree: &InstanceTree) -> Vec<BeamShape> {
    let mut out = Vec::new();
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::Beam) {
        if tree.get_bool(id, Property::Enabled) == Some(false) {
            continue;
        }
        let point = |p| {
            tree.get_ref(id, p)
                .and_then(|a| crate::movers::attachment_world(tree, a))
                .map(|(v, _)| to_bevy(v))
        };
        let (Some(from), Some(to)) = (point(Property::Attachment0), point(Property::Attachment1)) else {
            continue;
        };
        let n = |p, d: f64| tree.get_number(id, p).unwrap_or(d) as f32;
        out.push(BeamShape {
            id,
            from,
            to,
            width: ((n(Property::Width0, 1.0) + n(Property::Width1, 1.0)) / 2.0).max(0.01),
            colour: tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE),
            transparency: n(Property::Transparency, 0.0).clamp(0.0, 1.0),
            glow: n(Property::LightEmission, 0.0).clamp(0.0, 1.0),
        });
    }
    out
}

fn beam_material(c: playlibre_instance::Color3, transparency: f32, glow: f32) -> StandardMaterial {
    let base = Color::srgba(c.r, c.g, c.b, 1.0 - transparency);
    StandardMaterial {
        base_color: base,
        emissive: LinearRgba::from(Color::srgb(c.r, c.g, c.b)) * (glow * 2.0),
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        cull_mode: None,
        double_sided: true,
        ..default()
    }
}

fn sync_beams(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    meshes: Option<Res<PartMeshes>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    rigs: Query<&Transform, (With<CameraRig>, Without<BeamLink>)>,
    mut drawn: Query<(Entity, &mut BeamLink, &mut Transform, &MeshMaterial3d<StandardMaterial>)>,
) {
    let Some(meshes) = meshes else { return };
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let tree = engine.tree.borrow();
    let mut wanted: HashMap<InstanceId, (Transform, BeamShape)> = HashMap::new();
    for beam in beams(&tree) {
        let along = beam.to - beam.from;
        let length = along.length();
        if length < 1e-3 {
            continue;
        }
        let x = along / length;
        let mid = (beam.from + beam.to) / 2.0;
        // The strip turns about its length to face the camera.
        let to_eye = (eye - mid).normalize_or(Vec3::Z);
        let y = x.cross(to_eye).normalize_or(Vec3::Y);
        let z = x.cross(y);
        let transform = Transform::from_translation(mid)
            .with_rotation(Quat::from_mat3(&Mat3::from_cols(x, y, z)))
            .with_scale(Vec3::new(length, beam.width, 1.0));
        wanted.insert(beam.id, (transform, beam));
    }
    let key = |b: &BeamShape| (b.colour, b.transparency.to_bits(), b.glow.to_bits());
    for (entity, mut link, mut transform, handle) in &mut drawn {
        match wanted.remove(&link.0) {
            Some((t, beam)) => {
                transform.set_if_neq(t);
                if link.1 != key(&beam) {
                    link.1 = key(&beam);
                    if let Some(mut m) = materials.get_mut(&handle.0) {
                        *m = beam_material(beam.colour, beam.transparency, beam.glow);
                    }
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    for (id, (transform, beam)) in wanted {
        commands.spawn((
            BeamLink(id, key(&beam)),
            Mesh3d(meshes.quad.clone()),
            MeshMaterial3d(materials.add(beam_material(beam.colour, beam.transparency, beam.glow))),
            transform,
        ));
    }
}

/// How far away the sun, moon and stars are drawn: behind anything a map
/// holds, as the reference platform's sky is. The camera's depth reaches to infinity, so only
/// culling has to be told to keep them (see [`NoFrustumCulling`]).
const SKY_DISTANCE: f32 = 60_000.0;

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
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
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
    let horizon = look.horizon.mix(&GLOW, glow * 0.8);
    if dir.y >= 0.0 {
        // Thin glow, wider haze: the band is a few degrees deep.
        let t = 1.0 - (1.0 - dir.y).powi(5 + (glow * 6.0) as i32);
        horizon.mix(&look.zenith, t)
    } else {
        horizon.mix(&(horizon * 0.55), (-dir.y * 3.0).min(1.0))
    }
}

/// What the dome is coloured from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DomeLook {
    pub zenith: LinearRgba,
    pub horizon: LinearRgba,
    pub glow: f32,
    pub sun: Vec3,
}

impl DomeLook {
    fn of(look: &SkyLook) -> Self {
        Self {
            zenith: look.zenith.to_linear(),
            horizon: look.horizon.to_linear(),
            glow: look.glow,
            sun: look.sun_dir,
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
            || (self.glow > 0.0 && self.sun.angle_between(other.sun) > 0.02)
    }
}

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
    dome_directions().into_iter().map(|d| dome_colour(look, d).to_f32_array()).collect()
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
        RenderAssetUsages::default(),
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
            MeshMaterial3d(materials.add(glow_material(Color::WHITE, 0.0))),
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
                    ..default()
                })),
                Transform::from_translation(eye).with_scale(Vec3::splat(SKY_DISTANCE * 1.2)),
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
            SkyPiece::Sun => (look.sun, 0, 1.0),
            SkyPiece::SunGlow => (look.sun, 1, 4.0),
            SkyPiece::Moon => (look.moon, 2, 1.0),
            SkyPiece::MoonGlow => (look.moon, 3, 3.5),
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

impl TrailHistory {
    /// Notes where the attachments are at `time`, and forgets what is older
    /// than `lifetime`. A point is only added once they've moved a little.
    pub fn record(&mut self, time: f32, a: Vec3, b: Vec3, lifetime: f32) {
        let moved = self.points.back().is_none_or(|(_, pa, pb)| pa.distance(a) + pb.distance(b) > 0.1);
        if moved {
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
    pub fn strip(&self, time: f32, lifetime: f32) -> Vec<(Vec3, Vec3, f32)> {
        self.points
            .iter()
            .map(|(t, a, b)| (*a, *b, ((time - t) / lifetime.max(1e-3)).clamp(0.0, 1.0)))
            .collect()
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }
}

fn trail_mesh(strip: &[(Vec3, Vec3, f32)], transparency: f32) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let mut positions = Vec::new();
    let mut colours = Vec::new();
    let mut indices = Vec::new();
    for (i, (a, b, age)) in strip.iter().enumerate() {
        let alpha = (1.0 - age) * (1.0 - transparency);
        positions.push(a.to_array());
        positions.push(b.to_array());
        colours.push([1.0, 1.0, 1.0, alpha]);
        colours.push([1.0, 1.0, 1.0, alpha]);
        if i > 0 {
            let n = (i * 2) as u32;
            indices.extend([n - 2, n - 1, n + 1, n - 2, n + 1, n]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colours)
        .with_inserted_indices(Indices::U32(indices))
}

#[derive(Component)]
struct TrailLink(InstanceId);

/// A trail's corners, material and transparency this frame.
type TrailFrame = (Vec<(Vec3, Vec3, f32)>, StandardMaterial, f32);

#[allow(clippy::too_many_arguments)]
fn sync_trails(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    drawn: Query<(Entity, &TrailLink, &Mesh3d, &MeshMaterial3d<StandardMaterial>)>,
    mut histories: Local<HashMap<InstanceId, TrailHistory>>,
) {
    let now = time.elapsed_secs();
    let tree = engine.tree.borrow();
    let mut live: HashMap<InstanceId, TrailFrame> = HashMap::new();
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
        let transparency = n(Property::Transparency, 0.0).clamp(0.0, 1.0);
        let material = beam_material(colour, 0.0, n(Property::LightEmission, 0.0).clamp(0.0, 1.0));
        live.insert(id, (history.strip(now, lifetime), material, transparency));
    }
    histories.retain(|id, _| tree.class(*id) == Ok(ClassKind::Trail));
    for (entity, link, mesh, material) in &drawn {
        match live.remove(&link.0) {
            Some((strip, wanted, transparency)) => {
                let bare = strip.len() < 2;
                if (!bare || meshes.get(&mesh.0).is_some_and(|m| m.indices().is_some_and(|i| !i.is_empty())))
                    && let Some(mut m) = meshes.get_mut(&mesh.0)
                {
                    *m = trail_mesh(&strip, transparency);
                }
                if let Some(mut m) = materials.get_mut(&material.0)
                    && m.base_color != wanted.base_color
                {
                    *m = wanted;
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    for (id, (strip, material, transparency)) in live {
        commands.spawn((
            TrailLink(id),
            Mesh3d(meshes.add(trail_mesh(&strip, transparency))),
            MeshMaterial3d(materials.add(material)),
            Transform::IDENTITY,
            bevy::light::NotShadowCaster,
        ));
    }
}
