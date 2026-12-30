//! The look classes: what bloom, colour correction, atmosphere, selection
//! boxes and beams ask the renderer for.

use bevy::core_pipeline::tonemapping::Tonemapping;
use playlibre_engine::view_effects::{
    Air, base_grading, beams, bloom_look, blur_look, exposure_compensation, grading, selection_boxes,
    tonemapping,
};
use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId) -> InstanceId {
    let id = tree.create(class, "x").unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

#[test]
fn bloom_and_colour_correction_come_from_lighting() {
    let mut tree = InstanceTree::new();
    assert_eq!(bloom_look(&tree), None);
    assert_eq!(grading(&tree), base_grading());
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    let bloom = add(&mut tree, ClassKind::BloomEffect, lighting);
    let look = bloom_look(&tree).expect("a bloom");
    assert!(look.intensity > 0.0 && look.threshold > 0.0);
    tree.set(bloom, Property::Enabled, PropertyValue::Bool(false)).unwrap();
    assert_eq!(bloom_look(&tree), None, "a turned-off bloom does nothing");

    let cc = add(&mut tree, ClassKind::ColorCorrectionEffect, lighting);
    assert_eq!(grading(&tree), base_grading(), "the defaults change nothing");
    tree.set(cc, Property::Saturation, PropertyValue::Number(-1.0)).unwrap();
    tree.set(cc, Property::Contrast, PropertyValue::Number(0.5)).unwrap();
    let g = grading(&tree);
    assert_eq!(g.global.post_saturation, 0.0);
    assert_eq!(g.midtones.contrast, 1.5, "more contrast replaces the default's extra");
    tree.set(cc, Property::Saturation, PropertyValue::Number(0.4)).unwrap();
    tree.set(cc, Property::Contrast, PropertyValue::Number(-0.5)).unwrap();
    let g = grading(&tree);
    assert_eq!(g.global.post_saturation, 1.4, "not stacked on the default's");
    assert_eq!(g.midtones.contrast, base_grading().midtones.contrast * 0.5);
    tree.set(cc, Property::TintColor, PropertyValue::Color3(Color3::new(1.0, 0.8, 0.6))).unwrap();
    assert!(grading(&tree).global.temperature > 0.0, "an orange tint warms the picture");
}

#[test]
fn tone_mapping_and_exposure_come_from_lighting() {
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    assert_eq!(tonemapping(&tree), Tonemapping::AcesFitted);
    assert_eq!(exposure_compensation(&tree), 0.0);
    let cg = add(&mut tree, ClassKind::Other, lighting);
    tree.set(cg, Property::OtherClass, PropertyValue::String("ColorGradingEffect".into())).unwrap();
    assert_eq!(tonemapping(&tree), Tonemapping::AcesFitted);
    tree.set_extra(cg, "TonemapperPreset", Some(PropertyValue::Number(1.0))).unwrap();
    assert_eq!(tonemapping(&tree), Tonemapping::ReinhardLuminance);
    tree.set_extra(cg, "Enabled", Some(PropertyValue::Bool(false))).unwrap();
    assert_eq!(tonemapping(&tree), Tonemapping::AcesFitted);
    tree.set_extra(lighting, "ExposureCompensation", Some(PropertyValue::Number(9.0))).unwrap();
    assert_eq!(exposure_compensation(&tree), 3.0);
}

#[test]
fn bloom_leaves_sunlit_parts_alone() {
    // Sunlit white as the camera sees it: 10,000 lux at half strength over
    // pi, at the default exposure.
    let white = 5_000.0 / std::f32::consts::PI * bevy::camera::Exposure::default().exposure();
    assert!((white - playlibre_engine::view_effects::SUNLIT_WHITE).abs() < 0.05, "sunlit white is {white}");
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    let bloom = add(&mut tree, ClassKind::BloomEffect, lighting);
    // The default threshold (2) is above anything the sun lights, even at
    // Brightness 3 (1.5 times the sun).
    let look = bloom_look(&tree).unwrap();
    assert!(look.threshold > white * 1.5, "threshold {}", look.threshold);
    tree.set(bloom, Property::Threshold, PropertyValue::Number(0.5)).unwrap();
    assert!(bloom_look(&tree).unwrap().threshold < white, "a low threshold still makes sunlit parts glow");
}

#[test]
fn atmosphere_thickens_with_density_and_haze() {
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    let air = add(&mut tree, ClassKind::Atmosphere, lighting);
    let normal = Air::of(&tree, air).thickness();
    tree.set(air, Property::Haze, PropertyValue::Number(5.0)).unwrap();
    let now = Air::of(&tree, air);
    let (colour, hazy) = (now.colour, now.thickness());
    assert!(normal > 0.0 && hazy > normal);
    assert_eq!(colour, Color3::from_rgb8(199, 199, 199));
}

#[test]
fn selection_boxes_outline_parts_and_models_and_beams_join_attachments() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let model = add(&mut tree, ClassKind::Model, ws);
    let a = add(&mut tree, ClassKind::Part, model);
    tree.set(a, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 0.0))).unwrap();
    tree.set(a, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 2.0, 2.0))).unwrap();
    let b = add(&mut tree, ClassKind::Part, model);
    tree.set(b, Property::Position, PropertyValue::Vec3(Vec3::new(10.0, 0.0, 0.0))).unwrap();
    tree.set(b, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 2.0, 2.0))).unwrap();
    let outline = add(&mut tree, ClassKind::SelectionBox, ws);
    tree.set(outline, Property::Adornee, PropertyValue::Ref(Some(model))).unwrap();
    tree.set(outline, Property::LineThickness, PropertyValue::Number(0.0)).unwrap();
    let boxes = selection_boxes(&tree);
    assert_eq!(boxes.len(), 1);
    let (_, center, size) = boxes[0];
    assert!((center.x - 5.0).abs() < 1e-4 && (size.x - 12.0).abs() < 1e-4, "{center} {size}");
    tree.set(outline, Property::Visible, PropertyValue::Bool(false)).unwrap();
    assert!(selection_boxes(&tree).is_empty());

    let start = add(&mut tree, ClassKind::Attachment, a);
    let end = add(&mut tree, ClassKind::Attachment, b);
    let beam = add(&mut tree, ClassKind::Beam, a);
    tree.set(beam, Property::Attachment0, PropertyValue::Ref(Some(start))).unwrap();
    tree.set(beam, Property::Attachment1, PropertyValue::Ref(Some(end))).unwrap();
    tree.set(beam, Property::Width1, PropertyValue::Number(3.0)).unwrap();
    let drawn = beams(&tree);
    assert_eq!(drawn.len(), 1);
    assert!((drawn[0].to.x - drawn[0].from.x - 10.0).abs() < 1e-4);
    assert_eq!(drawn[0].width, 2.0);
}

#[test]
fn a_sky_shows_the_sun_by_day_and_stars_at_night() {
    use playlibre_engine::view_effects::{sky_look, star_directions};
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    tree.set(lighting, Property::ClockTime, PropertyValue::Number(0.0)).unwrap();
    let default = sky_look(&tree).expect("with no Sky, the default sky is drawn");
    assert!(default.moon.is_some() && default.stars == (3000, 1.0));
    let sky = add(&mut tree, ClassKind::Sky, lighting);
    tree.set(lighting, Property::ClockTime, PropertyValue::Number(12.0)).unwrap();
    let noon = sky_look(&tree).unwrap();
    let (sun, size) = noon.sun.expect("the sun is up at noon");
    assert!(sun.y > 0.9 && size == 21.0);
    assert!(noon.moon.is_none(), "the moon is below the ground");
    assert_eq!(noon.stars, (3000, 0.0));
    tree.set(lighting, Property::ClockTime, PropertyValue::Number(0.0)).unwrap();
    let midnight = sky_look(&tree).unwrap();
    assert!(midnight.sun.is_none() && midnight.moon.unwrap().0.y > 0.9);
    assert_eq!(midnight.stars.1, 1.0);
    tree.set(sky, Property::CelestialBodiesShown, PropertyValue::Bool(false)).unwrap();
    tree.set(sky, Property::StarCount, PropertyValue::Number(10.0)).unwrap();
    let hidden = sky_look(&tree).unwrap();
    assert!(hidden.moon.is_none() && hidden.stars.0 == 10);
    let stars = star_directions(500);
    assert_eq!(stars.len(), 500);
    assert!(stars.iter().all(|s| (s.length() - 1.0).abs() < 1e-4 && s.y > -0.15));
}

#[test]
fn a_trail_remembers_where_it_was_and_forgets_it_in_time() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::view_effects::TrailHistory;
    let mut trail = TrailHistory::default();
    for i in 0..10 {
        let x = i as f32;
        trail.record(i as f32 * 0.1, V::new(x, 0.0, 0.0), V::new(x, 1.0, 0.0), 0.5);
    }
    let strip: Vec<_> = trail.strip(0.9, 0.5).collect();
    // Only the last half second is left, newest last and least faded.
    assert_eq!(strip.len(), 6, "{strip:?}");
    assert_eq!(strip.last().unwrap().0, V::new(9.0, 0.0, 0.0));
    assert!(strip[0].2 > 0.9 && strip.last().unwrap().2 == 0.0);
    // Standing still adds nothing new, and the old part fades away.
    for i in 10..20 {
        trail.record(i as f32 * 0.1, V::new(9.0, 0.0, 0.0), V::new(9.0, 1.0, 0.0), 0.5);
    }
    assert_eq!(trail.strip(1.9, 0.5).len(), 1);
    // A thousand frames a second don't leave a thousand points.
    let mut fast = TrailHistory::default();
    for i in 0..1000 {
        let at = V::new(i as f32, 0.0, 0.0);
        fast.record(i as f32 * 0.001, at, at + V::Y, 2.0);
    }
    let strip: Vec<_> = fast.strip(0.999, 2.0).collect();
    assert!((80..=92).contains(&strip.len()), "{}", strip.len());
    assert_eq!(strip.last().unwrap().0, V::new(999.0, 0.0, 0.0));
}

#[test]
fn night_is_dark_blue_and_moonlit_not_grey() {
    use playlibre_engine::view::{night_ambient, sky_at};
    let noon = sky_at(12.0, 2.0);
    let midnight = sky_at(0.0, 2.0);
    assert_eq!(noon.daylight, 1.0);
    assert_eq!(midnight.daylight, 0.0);
    // The moon lights from above at midnight, not skimming the horizon,
    // and far more dimly than the sun.
    assert!(midnight.light_dir.y > 0.9, "{:?}", midnight.light_dir);
    assert!(midnight.illuminance > 0.0 && midnight.illuminance < noon.illuminance / 5.0);
    let sky = midnight.zenith.to_srgba();
    assert!(sky.blue > sky.red * 2.0 && sky.blue < 0.3, "a deep navy sky: {sky:?}");
    let horizon = midnight.horizon.to_srgba();
    assert!(horizon.blue > sky.blue, "the horizon is lighter than straight up");
    // The light never jumps: it fades out before swapping sun for moon.
    let mut last = sky_at(17.0, 2.0).illuminance;
    for i in 1..=200 {
        let now = sky_at(17.0 + i as f32 * 0.01, 2.0).illuminance;
        assert!((now - last).abs() < 300.0, "jump at {}: {last} -> {now}", 17.0 + i as f32 * 0.01);
        last = now;
    }
    // OutdoorAmbient dims at night; Ambient doesn't.
    let grey = Color3::new(0.5, 0.5, 0.5);
    let dark = Color3::new(0.1, 0.1, 0.1);
    assert_eq!(night_ambient(dark, Some(grey), 1.0), grey);
    assert!(night_ambient(dark, Some(grey), 0.0).r < 0.4);
    assert_eq!(night_ambient(grey, Some(dark), 0.0), grey);
}

#[test]
fn shadows_keep_their_colour() {
    // Contrast in the shadows turned everything darker than a quarter grey black.
    assert_eq!(base_grading().shadows.contrast, 1.0);
    let base = base_grading();
    assert!((base.midtones.contrast - 1.0).abs() < 1e-3, "colours are drawn as they are");
    // The shader has every step from the start (see `base_grading`).
    assert!(base.midtones.contrast != 1.0 && base.global.temperature != 0.0);
}

#[test]
fn the_moon_is_round_and_stars_differ() {
    use playlibre_engine::view_effects::{moon_image, star_colour};
    let moon = moon_image(64);
    let data = moon.data.as_ref().unwrap();
    let alpha = |x: usize, y: usize| data[(y * 64 + x) * 4 + 3];
    assert_eq!(alpha(0, 0), 0, "corners are clear");
    assert_eq!(alpha(32, 32), 255, "the middle is solid");
    let up = bevy::math::Vec3::Y;
    let shines: Vec<f32> = (0..100).map(|i| star_colour(i, up)[3]).collect();
    assert!(shines.iter().any(|s| *s < 0.3) && shines.iter().any(|s| *s > 0.7));
    assert!(star_colour(1, bevy::math::Vec3::new(1.0, -0.05, 0.0))[3] == 0.0, "stars fade at the horizon");
}

#[test]
fn clouds_follow_terrain_clouds() {
    use playlibre_engine::clouds::cloud_cover;
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    assert!(cloud_cover(&tree).is_some());
    let terrain = match tree.find_first_child_of_class(ws, ClassKind::Terrain).ok().flatten() {
        Some(t) => t,
        None => add(&mut tree, ClassKind::Terrain, ws),
    };
    let clouds = add(&mut tree, ClassKind::Clouds, terrain);
    tree.set(clouds, Property::Cover, PropertyValue::Number(0.9)).unwrap();
    let c = cloud_cover(&tree).unwrap();
    assert_eq!((c.cover, c.density), (0.9, 0.7));
    tree.set(clouds, Property::Enabled, PropertyValue::Bool(false)).unwrap();
    assert!(cloud_cover(&tree).is_none());
}

#[test]
fn cloud_noise_repeats() {
    let size = 16;
    let n = playlibre_engine::clouds::cloud_noise(size);
    assert_eq!(n.len(), (size * size * size * 2) as usize);
    let at = |x: u32, y: u32, z: u32| n[((z * size * size + y * size + x) * 2) as usize] as i32;
    let edge = (0..size).map(|y| (at(0, y, 3) - at(size - 1, y, 3)).abs()).max().unwrap();
    let inside = (0..size).map(|y| (at(5, y, 3) - at(4, y, 3)).abs()).max().unwrap();
    assert!(edge <= inside + 40, "wraps smoothly: {edge} vs {inside}");
}

#[test]
fn beams_bend_taper_and_repeat_their_pictures() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::view_effects::{BeamTextureMode, beam_scroll, beam_strip};
    let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run(
        "arc",
        r#"
        local function part(x)
            local p = Instance.new("Part")
            p.Anchored = true
            p.Position = Vector3.new(x, 0, 0)
            p.Parent = workspace
            return Instance.new("Attachment", p)
        end
        local a, b = part(0), part(10)
        local beam = Instance.new("Beam")
        beam.Attachment0 = a
        beam.Attachment1 = b
        beam.Width0 = 1
        beam.Width1 = 3
        beam.Segments = 8
        beam.Texture = "rbxasset://textures/arrow.png"
        beam.TextureMode = Enum.TextureMode.Wrap
        beam.TextureLength = 2
        beam.Parent = workspace
        -- Up from one end, and up into the other (Attachment1's X turned to point down).
        a.Orientation = Vector3.new(0, 0, 90)
        b.Orientation = Vector3.new(0, 0, -90)
        beam.CurveSize0 = 4
        beam.CurveSize1 = 4
        "#,
    )
    .unwrap();
    let tree = rt.tree().borrow();
    let drawn = beams(&tree);
    assert_eq!(drawn.len(), 1);
    let beam = &drawn[0];
    assert!(beam.curved());
    assert!(beam.bend0.abs_diff_eq(V::new(0.0, 4.0, 0.0), 1e-4), "{}", beam.bend0);
    assert!(beam.bend1.abs_diff_eq(V::new(10.0, 4.0, 0.0), 1e-4), "{}", beam.bend1);
    // An arch: the middle is 3 studs up (3/4 of the control points' height).
    assert!(beam.at(0.5).abs_diff_eq(V::new(5.0, 3.0, 0.0), 1e-4), "{}", beam.at(0.5));
    assert_eq!(beam.points().len(), 9);
    assert_eq!(beam.points_within(4).len(), 5);
    assert_eq!((beam.width0, beam.width1, beam.texture_mode), (1.0, 3.0, BeamTextureMode::Wrap));
    assert_eq!(beam.texture.as_deref(), Some("rbxasset://textures/arrow.png"));
    assert_eq!(beam.repeats(12.0), 6.0, "one picture every 2 studs");

    let strip = beam_strip(beam, V::new(5.0, 2.0, 50.0));
    assert_eq!(strip.len(), 9);
    let width = |i: usize| strip[i].0.distance(strip[i].1);
    assert!((width(0) - 1.0).abs() < 1e-3 && (width(8) - 3.0).abs() < 1e-3, "{} {}", width(0), width(8));
    assert_eq!(strip[0].2, 0.0);
    assert!(strip[8].2 > 5.0, "an arch is longer than 10 studs: {}", strip[8].2);
    assert!((beam_scroll(0.5, 3.0) - 0.5).abs() < 1e-6 && beam_scroll(-1.0, 0.25) == 0.75);

    // With no bend, it's one straight piece, whatever its Segments.
    drop(tree);
    rt.run("flat", "workspace.Beam.CurveSize0 = 0 workspace.Beam.CurveSize1 = 0").unwrap();
    let tree = rt.tree().borrow();
    assert_eq!(beams(&tree)[0].points().len(), 2);
}

#[test]
fn phones_draw_far_and_hidden_beams_and_trails_cheaper() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::view_effects::{TrailHistory, lean_pieces, out_of_sight};
    assert_eq!(lean_pieces(5.0), 16);
    assert_eq!(lean_pieces(40.0), 8);
    assert_eq!(lean_pieces(1000.0), 2);
    let ahead = V::NEG_Z;
    assert!(!out_of_sight(V::new(0.0, 0.0, -50.0), 2.0, V::ZERO, ahead, 300.0));
    assert!(out_of_sight(V::new(0.0, 0.0, -400.0), 2.0, V::ZERO, ahead, 300.0));
    assert!(out_of_sight(V::new(0.0, 0.0, 20.0), 2.0, V::ZERO, ahead, 300.0));
    assert!(!out_of_sight(V::new(0.0, 0.0, 1.0), 2.0, V::ZERO, ahead, 300.0));

    let (mut fine, mut coarse) = (TrailHistory::default(), TrailHistory::default());
    for i in 0..120 {
        let at = V::new(i as f32 * 0.2, 0.0, 0.0);
        fine.record_within(i as f32 / 120.0, at, at + V::Y, 5.0, 0.05, 0.0);
        coarse.record_every(i as f32 / 120.0, at, at + V::Y, 5.0, 0.05, 0.0, 1.0 / 30.0);
    }
    assert!(coarse.strip(1.0, 5.0).len() * 2 < fine.strip(1.0, 5.0).len());
    let (middle, reach) = coarse.bounds().unwrap();
    assert!(
        middle.abs_diff_eq(V::new(11.9, 0.5, 0.0), 1e-3) && (reach - 11.91).abs() < 0.01,
        "{middle} {reach}"
    );
}

#[test]
fn particle_pictures_play_their_flipbooks() {
    use playlibre_engine::effects::{Facing, FlipbookMode, card_turn, flipbook_of, highlight_on_top};
    let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run(
        "fx",
        r#"
        local p = Instance.new("Part", workspace)
        local e = Instance.new("ParticleEmitter", p)
        e.Texture = "rbxasset://textures/explosion.png"
        e.FlipbookLayout = Enum.ParticleFlipbookLayout.Grid4x4
        e.FlipbookMode = Enum.ParticleFlipbookMode.PingPong
        e.FlipbookFramerate = NumberRange.new(10, 20)
        e.FlipbookStartRandom = true
        local c = Instance.new("ParticleEmitter", p)
        c.Name = "Custom"
        c.FlipbookLayout = Enum.ParticleFlipbookLayout.Custom
        c.FlipbookSizeX = 3
        c.FlipbookSizeY = 2
        c.FlipbookMode = Enum.ParticleFlipbookMode.OneShot
        local h = Instance.new("Highlight", p)
        local o = Instance.new("Highlight", p)
        o.Name = "Behind"
        o.DepthMode = Enum.HighlightDepthMode.Occluded
        "#,
    )
    .unwrap();
    let tree = rt.tree().borrow();
    let part = tree
        .children(tree.workspace())
        .unwrap()
        .iter()
        .copied()
        .find(|c| tree.class(*c) == Ok(ClassKind::Part))
        .unwrap();
    let emitter = tree.find_first_child(part, "ParticleEmitter").unwrap().unwrap();
    let book = flipbook_of(&tree, emitter);
    assert_eq!((book.columns, book.rows, book.mode), (4, 4, FlipbookMode::PingPong));
    assert_eq!(book.rate, (10.0, 20.0));
    assert!(book.start_random);
    // Up 0..15, then back down: 1.6 s at 10 a second is frame 16 of the round, 14.
    assert_eq!(book.frame(0.35, 5.0, 10.0, 0, 0), 3);
    assert_eq!(book.frame(1.6, 5.0, 10.0, 0, 0), 14);
    assert_eq!(book.frame(3.0, 5.0, 10.0, 0, 0), 0);
    let (scale, offset) = book.place(6);
    assert_eq!((scale.x, offset.x, offset.y), (0.25, 0.5, 0.25));

    let custom = flipbook_of(&tree, tree.find_first_child(part, "Custom").unwrap().unwrap());
    assert_eq!((custom.columns, custom.rows, custom.frames()), (3, 2, 6));
    // Once over the whole life, whatever the rate.
    assert_eq!(custom.frame(0.0, 2.0, 100.0, 0, 0), 0);
    assert_eq!(custom.frame(1.0, 2.0, 100.0, 0, 0), 3);
    assert_eq!(custom.frame(1.99, 2.0, 100.0, 0, 0), 5);

    // Cards face the camera, or lie across the way they move.
    let camera = bevy::math::Quat::from_rotation_y(0.7);
    let facing = card_turn(Facing::Camera, camera, bevy::math::Vec3::ZERO, 0.0) * bevy::math::Vec3::Z;
    assert!(facing.abs_diff_eq(camera * bevy::math::Vec3::Z, 1e-5));
    let across = card_turn(Facing::VelocityPerpendicular, camera, bevy::math::Vec3::Y * 3.0, 0.0)
        * bevy::math::Vec3::Z;
    assert!(across.abs_diff_eq(bevy::math::Vec3::Y, 1e-5));
    let upright = card_turn(Facing::CameraWorldUp, camera, bevy::math::Vec3::ZERO, 0.0) * bevy::math::Vec3::Y;
    assert!(upright.abs_diff_eq(bevy::math::Vec3::Y, 1e-5));

    // Highlights show through walls unless told not to.
    assert!(highlight_on_top(&tree, tree.find_first_child(part, "Highlight").unwrap().unwrap()));
    assert!(!highlight_on_top(&tree, tree.find_first_child(part, "Behind").unwrap().unwrap()));
}

#[test]
fn blur_and_depth_of_field_come_from_lighting() {
    let mut tree = InstanceTree::new();
    assert_eq!(blur_look(&tree), None);
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    let dof = add(&mut tree, ClassKind::DepthOfFieldEffect, lighting);
    let look = blur_look(&tree).expect("depth of field");
    assert!(look.from == 0.0 && look.to > 10.0 && look.widest > 0.0);
    tree.set_extra(dof, "FocusDistance", Some(PropertyValue::Number(40.0))).unwrap();
    tree.set_extra(dof, "InFocusRadius", Some(PropertyValue::Number(0.0))).unwrap();
    let look = blur_look(&tree).unwrap();
    assert_eq!((look.from, look.to), (40.0, 40.0));
    tree.set_extra(dof, "FocusDistance", Some(PropertyValue::Number(60.0))).unwrap();
    tree.set_extra(dof, "InFocusRadius", Some(PropertyValue::Number(30.0))).unwrap();
    tree.set_extra(dof, "NearIntensity", Some(PropertyValue::Number(0.0))).unwrap();
    let look = blur_look(&tree).unwrap();
    assert_eq!((look.from, look.to, look.near), (30.0, 90.0, 0.0), "only the distance blurs");
    tree.set_extra(dof, "FarIntensity", Some(PropertyValue::Number(0.0))).unwrap();
    assert_eq!(blur_look(&tree), None, "no intensity, no blur");

    let blur = add(&mut tree, ClassKind::BlurEffect, lighting);
    let look = blur_look(&tree).expect("a blur");
    assert_eq!((look.to, look.widest), (0.0, 24.0), "a blur blurs everything");
    tree.set_extra(blur, "Size", Some(PropertyValue::Number(10.0))).unwrap();
    assert_eq!(blur_look(&tree).unwrap().widest, 10.0);
    tree.set_extra(blur, "Enabled", Some(PropertyValue::Bool(false))).unwrap();
    assert_eq!(blur_look(&tree), None);
}

#[test]
fn scripts_can_blur_the_view() {
    use playlibre_engine::session::PlaySession;
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::Script, "Blur").unwrap();
    tree.set(
        script,
        Property::Source,
        PropertyValue::String(
            r#"
            local blur = Instance.new("BlurEffect")
            blur.Size = 12
            blur.Parent = game:GetService("Lighting")
            local rays = Instance.new("SunRaysEffect")
            rays.Intensity = 0.5
            rays.Parent = game:GetService("Lighting")
            "#
            .into(),
        ),
    )
    .unwrap();
    tree.set_parent(script, Some(tree.workspace())).unwrap();
    let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
    let mut session = PlaySession::start(shared.clone(), false).unwrap();
    for _ in 0..3 {
        session.step(1.0 / 60.0, playlibre_engine::CharacterInput::default());
    }
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
    let tree = shared.borrow();
    assert_eq!(blur_look(&tree).unwrap().widest, 12.0);
    assert_eq!(playlibre_engine::sun_rays::rays_look(&tree).unwrap().intensity, 0.5);
}

/// The air, the sky's own light and shadow edges.
mod air {
    use bevy::prelude::Vec3;
    use playlibre_engine::view::{shadow_edge, sky_at, with_sky};
    use playlibre_engine::view_effects::Air;
    use playlibre_instance::{ClassKind, Color3, InstanceTree, Property, PropertyValue};

    fn an_atmosphere(extras: &[(&str, PropertyValue)]) -> Air {
        let mut tree = InstanceTree::new();
        let lighting = tree.service(ClassKind::Lighting).unwrap();
        let air = tree.create(ClassKind::Atmosphere, "Atmosphere").unwrap();
        tree.set_parent(air, Some(lighting)).unwrap();
        tree.set(air, Property::Haze, PropertyValue::Number(3.0)).unwrap();
        for (name, value) in extras {
            tree.set_extra(air, name, Some(value.clone())).unwrap();
        }
        Air::of(&tree, air)
    }

    #[test]
    fn decay_colours_the_air_away_from_the_sun_when_there_is_glare() {
        let red = Color3::new(1.0, 0.0, 0.0);
        let clear = an_atmosphere(&[("Decay", PropertyValue::Color3(red))]);
        assert_eq!(clear.towards(Vec3::NEG_X, Vec3::X).colour, clear.colour);
        let air =
            an_atmosphere(&[("Decay", PropertyValue::Color3(red)), ("Glare", PropertyValue::Number(2.0))]);
        let (towards, away) =
            (air.towards(Vec3::X, Vec3::X).colour, air.towards(Vec3::NEG_X, Vec3::X).colour);
        assert_eq!(towards, air.colour);
        assert!(away.g < air.colour.g - 0.2 && away.r > away.g, "{away:?}");
    }

    #[test]
    fn glare_needs_haze() {
        let air = an_atmosphere(&[("Glare", PropertyValue::Number(10.0))]);
        assert!(air.glow() > 0.3);
        assert_eq!(Air { haze: 0.0, ..air }.glow(), 0.0);
    }

    #[test]
    fn environment_diffuse_scale_adds_the_skys_light() {
        let ambient = Color3::new(0.27, 0.27, 0.27);
        let (noon, night) = (sky_at(12.0, 2.0), sky_at(0.0, 2.0));
        assert_eq!(with_sky(ambient, &noon, 0.0), ambient);
        let day = with_sky(ambient, &noon, 1.0);
        assert!(day.r > ambient.r + 0.1 && day.b > day.r, "{day:?}");
        let dark = with_sky(ambient, &night, 1.0);
        assert!(dark.g - ambient.g < (day.g - ambient.g) * 0.3, "{dark:?}");
    }

    #[test]
    fn shadow_softness_spreads_edges_past_the_usual_amount() {
        assert!(shadow_edge(0.0) < 0.0);
        assert_eq!(shadow_edge(0.2), 0.0);
        assert!(shadow_edge(0.5) > 0.3 && (shadow_edge(1.0) - 1.0).abs() < 1e-5);
    }
}

#[test]
fn effects_follow_their_curves() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::effects::{colour_curve, number_curve, sample_number};
    use playlibre_engine::view_effects::trail_look;
    let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run(
        "fx",
        r#"
        local p = Instance.new("Part", workspace)
        local e = Instance.new("ParticleEmitter", p)
        e.Color = ColorSequence.new(Color3.new(1, 0, 0), Color3.new(0, 0, 1))
        e.Transparency = NumberSequence.new({
            NumberSequenceKeypoint.new(0, 1),
            NumberSequenceKeypoint.new(0.2, 0),
            NumberSequenceKeypoint.new(1, 1),
        })
        e.Size = NumberSequence.new(1, 3)
        assert(typeof(e.Color) == "ColorSequence" and #e.Color.Keypoints == 2)
        assert(e.Color.Keypoints[2].Value == Color3.new(0, 0, 1))
        assert(#e.Transparency.Keypoints == 3 and e.Size.Keypoints[2].Value == 3)
        local plain = Instance.new("ParticleEmitter", p)
        plain.Name = "Plain"
        plain.Color = ColorSequence.new(Color3.new(0, 1, 0))
        assert(plain.Color.Keypoints[1].Value == Color3.new(0, 1, 0))
        local t = Instance.new("Trail", p)
        t.Transparency = NumberSequence.new(0, 1)
        t.WidthScale = NumberSequence.new(1, 0)
        t.LightEmission = 1
        t.FaceCamera = true
        t.MaxLength = 5
        "#,
    )
    .unwrap();
    let tree = rt.tree().borrow();
    let part = tree.find_first_child(tree.workspace(), "Part").unwrap().unwrap();
    let e = tree.find_first_child(part, "ParticleEmitter").unwrap().unwrap();
    assert_eq!(tree.get_color(e, Property::Color), Some(Color3::new(1.0, 0.0, 0.0)));
    let colours = colour_curve(&tree, e, "Color", V::ONE);
    assert_eq!(colours.last().unwrap().1, V::new(0.0, 0.0, 1.0));
    let see = number_curve(&tree, e, "Transparency", 0.0);
    assert!((sample_number(&see, 0.1) - 0.5).abs() < 1e-5 && (sample_number(&see, 0.6) - 0.5).abs() < 1e-5);
    assert_eq!(sample_number(&number_curve(&tree, e, "Size", 0.0), 0.5), 2.0);
    let plain = tree.find_first_child(part, "Plain").unwrap().unwrap();
    assert_eq!(colour_curve(&tree, plain, "Color", V::ONE)[0].1, V::new(0.0, 1.0, 0.0));

    let trail = tree.find_first_child(part, "Trail").unwrap().unwrap();
    let look = trail_look(&tree, trail);
    assert!(look.additive && look.face_camera && look.max_length == 5.0);
    assert_eq!(sample_number(&look.width, 0.25), 0.75);
    assert!(look.colour_at(0.0).alpha == 1.0 && look.colour_at(1.0).alpha == 0.0);
}

#[test]
fn particles_leave_their_shapes_the_right_way() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::effects::{Emission, Source};
    let mut seed = 7u32;
    let mut r = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let half = V::new(2.0, 1.0, 3.0);
    let sphere = Emission { source: Source::Sphere, way: 1.0, surface: true, partial: 1.0 };
    for _ in 0..50 {
        let (at, out) = sphere.start(half, V::Y, &mut r);
        assert!(((at / half).length() - 1.0).abs() < 1e-4, "{at}");
        assert!(at.dot(out) > 0.0 && (out.length() - 1.0).abs() < 1e-4);
    }
    let inward = Emission { way: -1.0, ..sphere };
    let (at, out) = inward.start(half, V::Y, &mut r);
    assert!(at.dot(out) < 0.0);
    let disc = Emission { source: Source::Disc, way: 1.0, surface: false, partial: 0.5 };
    for _ in 0..50 {
        let (at, out) = disc.start(V::ONE, V::Y, &mut r);
        assert!(at.y.abs() < 1e-5 && out.y.abs() < 1e-5);
        assert!((0.5 - 1e-4..=1.0 + 1e-4).contains(&at.length()), "{at}");
    }
    let face = Emission { surface: true, ..Emission::BOX };
    let (at, out) = face.start(half, V::NEG_Z, &mut r);
    assert_eq!((at.z, out), (-3.0, V::NEG_Z));
}

#[test]
fn trails_keep_to_their_longest() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::view_effects::{TrailHistory, trail_edges};
    let mut trail = TrailHistory::default();
    for i in 0..40 {
        let x = i as f32 * 0.5;
        trail.record_within(i as f32 * 0.1, V::new(x, 0.0, 0.0), V::new(x, 1.0, 0.0), 100.0, 0.1, 5.0);
    }
    let strip: Vec<_> = trail.strip_run(4.0, 100.0).collect();
    let length = strip.last().unwrap().3 - strip[0].3;
    assert!((4.5..=5.5).contains(&length), "{length}");
    let (a, b) = trail_edges(V::ZERO, V::Y * 2.0, 0.5, V::X, None);
    assert_eq!((a, b), (V::new(0.0, 0.5, 0.0), V::new(0.0, 1.5, 0.0)));
    let (a, b) = trail_edges(V::ZERO, V::Y * 2.0, 1.0, V::X, Some(V::new(0.0, 10.0, 0.0)));
    assert!((a.y - 1.0).abs() < 1e-5 && (b.y - 1.0).abs() < 1e-5 && (a - b).length() > 1.99);
}

#[test]
fn the_sun_leans_with_the_latitude() {
    use playlibre_engine::view::sky_now;
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    tree.set(lighting, Property::ClockTime, PropertyValue::Number(12.0)).unwrap();
    let mut lean = |latitude: f64| {
        tree.set_extra(lighting, "GeographicLatitude", Some(PropertyValue::Number(latitude))).unwrap();
        sky_now(&tree).sun
    };
    assert!((lean(23.5).y - 1.0).abs() < 1e-4);
    assert!((lean(0.0).z + 0.3987).abs() < 1e-3);
    assert!(lean(60.0).z > 0.5);
}
