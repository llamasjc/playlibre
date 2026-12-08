//! A game's own sky: skybox and sun/moon pictures kept on a Sky, and the
//! clouds of a Clouds in Terrain, as the renderer reads them.

use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId) -> InstanceId {
    let id = tree.create(class, "x").unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

#[test]
fn a_skys_own_pictures_are_read_by_either_name_and_built_in_ones_are_not() {
    use playlibre_engine::sky_pictures::{FACES, skybox, skybox_turn};
    use playlibre_engine::view_effects::sky_look;
    let mut tree = InstanceTree::new();
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    let sky = add(&mut tree, ClassKind::Sky, lighting);
    let text = |s: &str| Some(PropertyValue::String(s.into()));
    assert_eq!(skybox(&tree), None, "no pictures: the built-in sky");
    tree.set_extra(sky, "SkyboxBk", text("rbxasset://textures/sky/sky512_bk.tex")).unwrap();
    tree.set_extra(sky, "SunTextureId", text("rbxasset://sky/sun.jpg")).unwrap();
    assert_eq!(skybox(&tree), None, "the reference platform's own sky is drawn as ours");
    assert_eq!(sky_look(&tree).unwrap().sun_picture, None);
    tree.set_extra(sky, "SkyboxFt", text("rbxassetid://11")).unwrap();
    tree.set_extra(sky, "SkyboxUpContent", text("rbxassetid://12")).unwrap();
    let faces = skybox(&tree).expect("a skybox");
    assert_eq!(faces[0].as_deref(), Some("rbxassetid://11"));
    assert_eq!(faces[4].as_deref(), Some("rbxassetid://12"));
    assert_eq!(faces[2], None);
    assert_eq!(FACES[0].toward, bevy::math::Vec3::NEG_Z);
    tree.set_extra(sky, "MoonTextureContent", text("moon.png")).unwrap();
    let look = sky_look(&tree).unwrap();
    assert_eq!(look.moon_picture.as_deref(), Some("moon.png"));
    assert_eq!(skybox_turn(&tree), bevy::math::Quat::IDENTITY);
    tree.set_extra(sky, "SkyboxOrientation", Some(PropertyValue::Vec3(Vec3::new(0.0, 90.0, 0.0)))).unwrap();
    let turned = skybox_turn(&tree) * bevy::math::Vec3::NEG_Z;
    assert!((turned - bevy::math::Vec3::NEG_X).length() < 1e-4, "{turned}");
}

#[test]
fn skybox_sides_meet_edge_to_edge() {
    use bevy::math::Vec3 as V;
    use playlibre_engine::sky_pictures::{FACES, face_mesh};
    // Every corner of every side is a corner of the cube, and the front
    // picture's top left is up and to the left when looking along -Z.
    for face in &FACES {
        let mesh = face_mesh(face);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
            mesh.attribute(bevy::mesh::Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("positions")
        };
        assert!(points.iter().all(|p| p.iter().all(|c| c.abs() == 1.0)), "{points:?}");
    }
    let front = face_mesh(&FACES[0]);
    let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
        front.attribute(bevy::mesh::Mesh::ATTRIBUTE_POSITION)
    else {
        panic!()
    };
    assert_eq!(V::from(points[0]), V::new(-1.0, 1.0, -1.0), "picture's top left");
}

#[test]
fn clouds_in_terrain_cover_as_much_of_the_sky_as_asked() {
    use playlibre_engine::sky_pictures::{cloud_look, cloud_pixels};
    let mut tree = InstanceTree::new();
    assert_eq!(cloud_look(&tree), None);
    let terrain = tree.terrain_or_make().unwrap();
    let clouds = tree.create(ClassKind::Other, "Clouds").unwrap();
    tree.set(clouds, Property::OtherClass, PropertyValue::String("Clouds".into())).unwrap();
    tree.set_parent(clouds, Some(terrain)).unwrap();
    let look = cloud_look(&tree).expect("clouds");
    assert_eq!((look.cover, look.density, look.colour), (0.5, 0.7, Color3::WHITE));
    tree.set_extra(clouds, "Enabled", Some(PropertyValue::Bool(false))).unwrap();
    assert_eq!(cloud_look(&tree), None);
    tree.set_extra(clouds, "Enabled", None).unwrap();
    tree.set_extra(clouds, "Cover", Some(PropertyValue::Number(0.0))).unwrap();
    assert_eq!(cloud_look(&tree), None, "no cover, no clouds");
    for cover in [0.2, 0.5, 0.8] {
        let pixels = cloud_pixels(cover, 1.0);
        let cloudy = pixels.chunks(4).filter(|p| p[3] > 127).count() as f32 / (pixels.len() / 4) as f32;
        assert!((cloudy - cover).abs() < 0.08, "cover {cover}: {cloudy}");
    }
    let thin = cloud_pixels(0.5, 0.0);
    assert!(thin.chunks(4).all(|p| p[3] < 90), "thin clouds show the sky through");
}

#[test]
fn scripts_can_set_a_skybox_and_clouds() {
    use playlibre_engine::session::PlaySession;
    use playlibre_engine::sky_pictures::{cloud_look, skybox};
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::Script, "Sky").unwrap();
    tree.set(
        script,
        Property::Source,
        PropertyValue::String(
            r#"
            local sky = Instance.new("Sky")
            sky.SkyboxFt = "rbxassetid://5"
            sky.SunTextureId = "rbxassetid://6"
            sky.Parent = game:GetService("Lighting")
            local clouds = Instance.new("Clouds")
            clouds.Cover = 0.8
            clouds.Color = Color3.new(1, 0, 0)
            clouds.Parent = workspace.Terrain
            "#
            .into(),
        ),
    )
    .unwrap();
    tree.set_parent(script, Some(tree.workspace())).unwrap();
    tree.terrain_or_make().unwrap();
    let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
    let mut session = PlaySession::start(shared.clone(), false).unwrap();
    for _ in 0..5 {
        session.step(1.0 / 60.0, playlibre_engine::CharacterInput::default());
    }
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
    let tree = shared.borrow();
    assert_eq!(skybox(&tree).unwrap()[0].as_deref(), Some("rbxassetid://5"));
    assert_eq!(
        playlibre_engine::view_effects::sky_look(&tree).unwrap().sun_picture.as_deref(),
        Some("rbxassetid://6")
    );
    let clouds = cloud_look(&tree).expect("clouds");
    assert!((clouds.cover - 0.8).abs() < 1e-6 && clouds.colour == Color3::new(1.0, 0.0, 0.0));
}
