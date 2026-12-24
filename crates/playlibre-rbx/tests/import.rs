//! Opening files saved by the reference editor: real sample files (from the
//! rbx-test-files collection, MIT licensed, in `tests/files`), and a small
//! game built here and saved in both formats.

use std::path::{Path, PathBuf};

use playlibre_engine::session::PlaySession;
use playlibre_engine::{CharacterInput, LogLevel};
use playlibre_instance::{ClassKind, EnumValue, InstanceTree, Material, PartShape, Property, PropertyValue};
use rbx_dom_weak::types::{
    Attributes, CFrame, Color3uint8, Enum, Matrix3, Tags, UDim, UDim2, Variant, Vector3,
};
use rbx_dom_weak::{InstanceBuilder, WeakDom};

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(name)
}

fn find(tree: &InstanceTree, name: &str) -> playlibre_instance::InstanceId {
    tree.descendants(tree.root())
        .unwrap()
        .into_iter()
        .find(|id| tree.name(*id) == Ok(name))
        .unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn every_sample_file_opens() {
    for name in [
        "baseplate-566-binary.rbxl",
        "baseplate-566-xml.rbxlx",
        "all-instances-415-binary.rbxl",
        "three-unique-parts-binary.rbxm",
        "unions-xml.rbxmx",
        "three-screengui-binary.rbxm",
        "weldconstraint-xml.rbxmx",
        "attributes-binary.rbxm",
        "tags-xml.rbxmx",
    ] {
        let (tree, report) = playlibre_rbx::open(&file(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(report.instances > 0, "{name}: {report:?}");
        assert!(tree.descendants(tree.root()).unwrap().len() > report.instances / 2);
    }
}

#[test]
fn a_baseplate_place_brings_its_baseplate_and_spawn() {
    for name in ["baseplate-566-binary.rbxl", "baseplate-566-xml.rbxlx"] {
        let (tree, _) = playlibre_rbx::open(&file(name)).unwrap();
        let plate = find(&tree, "Baseplate");
        assert_eq!(tree.parent(plate).unwrap(), Some(tree.workspace()));
        let size = tree.get_vec3(plate, Property::Size).unwrap();
        assert!(size.x >= 512.0 && size.y > 1.0, "{name}: {size:?}");
        assert_eq!(tree.get_bool(plate, Property::Anchored), Some(true));
        let spawn = tree.descendants_of_class(tree.workspace(), ClassKind::SpawnLocation);
        assert_eq!(spawn.len(), 1, "{name}");
    }
}

#[test]
fn the_all_instances_place_keeps_scripts_parts_and_gui() {
    let (tree, report) = playlibre_rbx::open(&file("all-instances-415-binary.rbxl")).unwrap();
    assert!(report.instances > 150, "{report:?}");
    assert_eq!(report.scripts, 3, "{report:?}");
    // Wedges keep their shape.
    let wedge = find(&tree, "Wedge");
    assert_eq!(
        tree.get(wedge, Property::Shape).unwrap(),
        PropertyValue::Enum(EnumValue::Shape(PartShape::Wedge))
    );
    for class in
        [ClassKind::ScreenGui, ClassKind::Frame, ClassKind::TextLabel, ClassKind::Humanoid, ClassKind::Tool]
    {
        assert!(!tree.descendants_of_class(tree.root(), class).is_empty(), "{class:?}");
    }
}

#[test]
fn links_attributes_and_tags_come_across() {
    let (tree, _) = playlibre_rbx::open(&file("weldconstraint-xml.rbxmx")).unwrap();
    let weld = tree.descendants_of_class(tree.root(), ClassKind::WeldConstraint)[0];
    let (a, b) = (find(&tree, "A"), find(&tree, "B"));
    assert_eq!(tree.get_ref(weld, Property::Part0), Some(a));
    assert_eq!(tree.get_ref(weld, Property::Part1), Some(b));

    let (tree, _) = playlibre_rbx::open(&file("tags-xml.rbxmx")).unwrap();
    let folder = tree.descendants_of_class(tree.workspace(), ClassKind::Folder)[0];
    for tag in ["My", "Cool", "Tags"] {
        assert!(tree.has_tag(folder, tag).unwrap(), "{tag}");
    }

    let (tree, _) = playlibre_rbx::open(&file("attributes-binary.rbxm")).unwrap();
    let folder = tree.descendants_of_class(tree.workspace(), ClassKind::Folder)[0];
    assert_eq!(
        tree.get_attribute(folder, "String").unwrap(),
        Some(PropertyValue::String("Hello, world!".into()))
    );
    assert_eq!(tree.get_attribute(folder, "Number").unwrap(), Some(PropertyValue::Number(12345.0)));
    assert_eq!(tree.get_attribute(folder, "Boolean").unwrap(), Some(PropertyValue::Bool(true)));
    // Kinds with no value of their own here are kept as text scripts read
    // back as the kind they were.
    for name in ["NumberRange", "NumberSequence", "ColorSequence", "Rect"] {
        match tree.get_attribute(folder, name).unwrap() {
            Some(PropertyValue::String(text)) => {
                let rest = text.strip_prefix(playlibre_instance::RICH_ATTRIBUTE).expect(name);
                assert!(rest.starts_with(name), "{name}: {rest}");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

#[test]
fn custom_physical_properties_come_across() {
    let (tree, report) = playlibre_rbx::open(&file("three-unique-parts-binary.rbxm")).unwrap();
    assert!(
        !report.skipped_properties.contains_key("Part.CustomPhysicalProperties"),
        "{:?}",
        report.skipped_properties
    );
    let parts = tree.descendants_of_class(tree.root(), ClassKind::Part);
    assert!(parts.iter().any(|p| playlibre_instance::physical::custom(&tree, *p).is_some()));
}

#[test]
fn particle_lifetimes_and_speeds_come_across() {
    let (tree, report) = playlibre_rbx::open(&file("all-instances-415-binary.rbxl")).unwrap();
    let emitter = tree.descendants_of_class(tree.root(), ClassKind::ParticleEmitter)[0];
    assert!(tree.get(emitter, Property::Lifetime).is_ok());
    assert!(
        !report.skipped_properties.contains_key("ParticleEmitter.Lifetime"),
        "{:?}",
        report.skipped_properties
    );
    assert!(!report.skipped_properties.contains_key("ParticleEmitter.Speed"));
}

/// A rotation of `degrees` about Y, as the file stores it (by rows).
fn turned_y(degrees: f32) -> Matrix3 {
    let (s, c) = degrees.to_radians().sin_cos();
    Matrix3::new(Vector3::new(c, 0.0, s), Vector3::new(0.0, 1.0, 0.0), Vector3::new(-s, 0.0, c))
}

/// A small game, as Studio would save it.
fn game() -> WeakDom {
    let part = |name: &str, x: f32| {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("CFrame", CFrame::new(Vector3::new(x, 4.0, 0.0), turned_y(90.0)))
            .with_property("Size", Vector3::new(4.0, 1.0, 2.0))
            .with_property("Anchored", true)
            .with_property("Color", Color3uint8::new(255, 0, 0))
            .with_property("Material", Enum::from_u32(288)) // Neon
            .with_property("Transparency", 0.25f32)
    };
    let model = InstanceBuilder::new("Model").with_name("Car").with_child(part("Body", 10.0));
    let body_ref = model.referent();
    let _ = body_ref;
    let mut attributes = Attributes::new();
    attributes.insert("Speed".into(), Variant::Float64(42.0));
    let mut tags = Tags::new();
    tags.push("Kart");
    let model = model.with_property("Attributes", attributes).with_property("Tags", tags);
    let server = InstanceBuilder::new("Script").with_name("Main").with_property(
        "Source",
        "local car = workspace:WaitForChild('Car')\n\
         print('car speed', car:GetAttribute('Speed'))\n\
         print('body at', car.Body.Position.X, car.Body.Orientation.Y)\n\
         print('neon', car.Body.Material == Enum.Material.Neon)",
    );
    let client = InstanceBuilder::new("LocalScript")
        .with_name("Hello")
        .with_property("Source", "print('hello from ' .. script.Parent.ClassName)");
    let gui = InstanceBuilder::new("ScreenGui").with_name("HUD").with_child(
        InstanceBuilder::new("TextLabel")
            .with_name("Coins")
            .with_property("Text", "Coins: 0")
            .with_property("Size", UDim2::new(UDim::new(0.0, 200), UDim::new(0.0, 50)))
            .with_property("Position", UDim2::new(UDim::new(0.5, -100), UDim::new(0.0, 10))),
    );
    WeakDom::new(
        InstanceBuilder::new("DataModel")
            .with_child(InstanceBuilder::new("Workspace").with_child(model).with_child(part("Plate", 0.0)))
            .with_child(InstanceBuilder::new("Lighting").with_property("ClockTime", 20.0f32))
            .with_child(InstanceBuilder::new("ServerScriptService").with_child(server))
            .with_child(InstanceBuilder::new("StarterGui").with_child(gui))
            .with_child(
                InstanceBuilder::new("StarterPlayer")
                    .with_child(InstanceBuilder::new("StarterPlayerScripts").with_child(client)),
            )
            .with_child(InstanceBuilder::new("SoundService"))
            .with_child(InstanceBuilder::new("Chat").with_child(InstanceBuilder::new("Folder"))),
    )
}

fn saved(binary: bool) -> Vec<u8> {
    let dom = game();
    let mut out = Vec::new();
    let roots = dom.root().children().to_vec();
    if binary {
        rbx_binary::to_writer(&mut out, &dom, &roots).unwrap();
    } else {
        rbx_xml::to_writer_default(&mut out, &dom, &roots).unwrap();
    }
    out
}

#[test]
fn a_game_saved_both_ways_comes_across_and_plays() {
    for binary in [true, false] {
        let dom = playlibre_rbx::read_dom(&saved(binary)).unwrap();
        let mut tree = InstanceTree::new();
        let report = playlibre_rbx::import_place(&mut tree, &dom);
        assert_eq!(report.skipped_services, ["Chat"], "{report:?}");

        let body = find(&tree, "Body");
        assert_eq!(tree.get_vec3(body, Property::Position).unwrap().x, 10.0);
        assert!((tree.get_vec3(body, Property::Orientation).unwrap().y - 90.0).abs() < 0.01);
        assert_eq!(
            tree.get(body, Property::Material).unwrap(),
            PropertyValue::Enum(EnumValue::Material(Material::Neon))
        );
        let red = tree.get_color(body, Property::Color).unwrap();
        assert!(red.r > 0.99 && red.g < 0.01);
        assert_eq!(tree.get_number(body, Property::Transparency), Some(0.25));
        let lighting = tree.service(ClassKind::Lighting).unwrap();
        assert_eq!(tree.get_number(lighting, Property::ClockTime), Some(20.0));
        let label = find(&tree, "Coins");
        assert_eq!(
            tree.get(label, Property::GuiPosition).unwrap(),
            PropertyValue::UDim2(playlibre_instance::UDim2::new(0.5, -100.0, 0.0, 10.0))
        );
        let car = find(&tree, "Car");
        assert!(tree.has_tag(car, "Kart").unwrap());
        // The local script landed in the starter player's own folder.
        let folder = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
        assert_eq!(tree.children(folder).unwrap().len(), 1);

        let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session = PlaySession::start(shared, true).unwrap();
        for _ in 0..10 {
            session.step(1.0 / 60.0, CharacterInput::default());
        }
        let log = session.take_log();
        assert!(log.iter().all(|l| l.level != LogLevel::Error), "{log:?}");
        let text: Vec<String> = log.into_iter().map(|l| l.text).collect();
        for line in ["car speed 42", "body at 10 90", "neon true", "hello from PlayerScripts"] {
            assert!(text.iter().any(|t| t == line), "missing {line:?} in {text:?}");
        }
    }
}

#[test]
fn unions_keep_their_carved_shape() {
    let (tree, report) = playlibre_rbx::open(&file("unions-xml.rbxmx")).unwrap();
    assert!(!report.files.is_empty(), "{report:?}");
    let parts = tree.descendants_of_class(tree.workspace(), ClassKind::Part);
    let with_shapes: Vec<_> = parts
        .iter()
        .filter_map(|p| tree.get_string(*p, Property::MeshId).filter(|m| m.starts_with("union-")))
        .collect();
    assert!(!with_shapes.is_empty());
    for name in with_shapes {
        let (_, text) = report.files.iter().find(|(n, _)| *n == name).expect("its model is made");
        let model = playlibre_engine::mesh_files::parse(text).expect("the model reads back");
        assert!(model.positions.len() >= 12 * 3, "more than a box's worth of triangles");
    }
}

/// A terrain blob: one chunk with a full grass voxel, a half-full rock
/// voxel on top of it, then air.
fn terrain_blob() -> Vec<u8> {
    let mut blob = vec![0x01, 0x05];
    blob.extend([0u8; 12]);
    // Voxel (0,0,0) grass; air up to (0,1,0); half rock; then air to the end.
    blob.extend([0x02]);
    let air = |mut n: u32, blob: &mut Vec<u8>| {
        while n > 0 {
            let run = n.min(256);
            blob.extend([0x80, (run - 1) as u8]);
            n -= run;
        }
    };
    air(32 * 32 - 1, &mut blob);
    blob.extend([0x48, 0x80]);
    air(32 * 32 * 32 - 32 * 32 - 1, &mut blob);
    blob
}

#[test]
fn terrain_meshes_and_old_style_meshes_come_across() {
    let dom = WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("Workspace")
                .with_child(
                    InstanceBuilder::new("Terrain")
                        .with_property("SmoothGrid", Variant::BinaryString(terrain_blob().into())),
                )
                .with_child(InstanceBuilder::new("Part").with_name("Ball").with_child(
                    InstanceBuilder::new("SpecialMesh").with_property("MeshType", Enum::from_u32(3)),
                ))
                .with_child(
                    InstanceBuilder::new("Part").with_name("Rock").with_child(
                        InstanceBuilder::new("SpecialMesh")
                            .with_property("MeshType", Enum::from_u32(5))
                            .with_property("MeshId", rbx_dom_weak::types::ContentId::from("rbxassetid://42")),
                    ),
                )
                .with_child(
                    InstanceBuilder::new("MeshPart")
                        .with_name("Statue")
                        .with_property("MeshId", rbx_dom_weak::types::ContentId::from("rbxassetid://77")),
                )
                .with_child(InstanceBuilder::new("CornerWedgePart").with_name("Corner"))
                .with_child(InstanceBuilder::new("ViewportFrame").with_name("View")),
        ),
    );
    let mut out = Vec::new();
    let roots = dom.root().children().to_vec();
    rbx_binary::to_writer(&mut out, &dom, &roots).unwrap();
    let dom = playlibre_rbx::read_dom(&out).unwrap();
    let mut tree = InstanceTree::new();
    let report = playlibre_rbx::import_place(&mut tree, &dom);

    // Terrain: a full voxel of grass with a half-full one of rock above.
    let terrain = tree.terrain().expect("terrain");
    let voxels = tree.voxels(terrain).unwrap();
    assert_eq!(voxels.get(0, 0, 0), Some(Material::Grass));
    assert_eq!(voxels.get(0, 1, 0), Some(Material::Rock));
    assert_eq!(voxels.get(0, 2, 0), None);
    assert_eq!(report.terrain_cells, 2);

    let shape = |name| tree.get(find(&tree, name), Property::Shape).unwrap();
    assert_eq!(shape("Ball"), PropertyValue::Enum(EnumValue::Shape(PartShape::Ball)));
    let mesh = |name| tree.get_string(find(&tree, name), Property::MeshId).unwrap();
    assert_eq!(mesh("Rock"), "rbxassetid://42");
    assert_eq!(mesh("Statue"), "rbxassetid://77");
    assert_eq!(mesh("Corner"), "cornerwedge.obj");
    assert!(report.files.iter().any(|(n, _)| n == "cornerwedge.obj"));
    assert_eq!(tree.class(find(&tree, "View")), Ok(ClassKind::Frame));
}

#[test]
fn expanded_terrain_is_read() {
    for name in ["expanded-terrain-binary.rbxm", "expanded-terrain-xml.rbxmx"] {
        let (tree, report) = playlibre_rbx::open(&file(name)).unwrap();
        assert_eq!(report.terrain_cells, 32, "{name}");
        let voxels = tree.voxels(tree.terrain().unwrap()).unwrap();
        assert_eq!(voxels.get(-2, 0, -2), Some(Material::Grass));
        assert_eq!(voxels.get(1, 1, 1), Some(Material::Grass));
        assert_eq!(voxels.get(2, 0, 0), None);
    }
}

#[test]
fn expanded_terrain_matches_the_old_format() {
    let blob = std::fs::read(file("expanded-terrain-sample.bin")).unwrap();
    let voxels = playlibre_rbx::terrain::decode_expanded(&blob, &Default::default()).unwrap();
    let full = |v: &playlibre_rbx::terrain::Voxel| (v.material, (v.solid * 255.0).round() as u8);
    assert_eq!(full(&voxels[&(0, 0, 0)]), (2, 255));
    assert_eq!(voxels[&(50, 0, 0)].water, 1.0);
    assert_eq!(full(&voxels[&(100, 0, 0)]), (8, 255));
    assert_eq!(full(&voxels[&(98, -2, -1)]), (8, 209));
    assert_eq!(full(&voxels[&(97, -2, -1)]), (8, 11));
    assert_eq!(voxels.len(), 138);
    let (cells, _) = playlibre_rbx::terrain::cells(&voxels);
    assert_eq!(cells.len(), 58);
}

#[test]
fn published_unions_take_their_shape_from_a_saved_asset() {
    let source = playlibre_rbx::read_dom(&std::fs::read(file("unions-xml.rbxmx")).unwrap()).unwrap();
    let union = source
        .descendants()
        .find(|i| i.class == "UnionOperation" && i.properties.contains_key(&"MeshData".into()))
        .unwrap();
    let mut asset = InstanceBuilder::new("PartOperationAsset");
    for name in ["MeshData", "PhysicsData"] {
        if let Some(v) = union.properties.get(&name.into()) {
            asset = asset.with_property(name, v.clone());
        }
    }
    let dir = std::env::temp_dir().join(format!("unions-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    let save = |dom: &WeakDom, path: PathBuf| {
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
        std::fs::write(path, out).unwrap();
    };
    save(&WeakDom::new(InstanceBuilder::new("DataModel").with_child(asset)), dir.join("assets/123.rbxm"));
    let place = |id: &str| {
        WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("Workspace").with_child(
                    InstanceBuilder::new("UnionOperation")
                        .with_name("Online")
                        .with_property("AssetId", Variant::ContentId(format!("rbxassetid://{id}").into())),
                ),
            ),
        )
    };
    save(&place("123"), dir.join("a.rbxl"));
    save(&place("456"), dir.join("b.rbxl"));

    let (tree, report) = playlibre_rbx::open(&dir.join("a.rbxl")).unwrap();
    let name = tree.get_string(find(&tree, "Online"), Property::MeshId).unwrap();
    assert!(name.starts_with("union-"), "{name}");
    assert!(report.files.iter().any(|(n, _)| *n == name));
    let (tree, _) = playlibre_rbx::open(&dir.join("b.rbxl")).unwrap();
    assert_eq!(tree.get_string(find(&tree, "Online"), Property::MeshId).unwrap(), "rbxassetid://456");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unions_saved_as_their_parts_are_rebuilt() {
    let binary = |dom: &WeakDom| {
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
        out
    };
    let block = |size: Vector3, y: f32| {
        InstanceBuilder::new("Part")
            .with_property("Size", size)
            .with_property("CFrame", CFrame::new(Vector3::new(0.0, y, 0.0), Matrix3::identity()))
    };
    let hole = binary(&WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(block(Vector3::new(2.0, 2.0, 2.0), 0.0)),
    ));
    let parts = binary(&WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(block(Vector3::new(4.0, 4.0, 4.0), 0.0)).with_child(
            InstanceBuilder::new("NegateOperation")
                .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                .with_property("CFrame", CFrame::new(Vector3::new(0.0, 2.0, 0.0), Matrix3::identity()))
                .with_property("ChildData", Variant::BinaryString(hole.into())),
        ),
    ));
    let dom = WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("Workspace").with_child(
                InstanceBuilder::new("UnionOperation")
                    .with_name("Cup")
                    .with_property("Size", Vector3::new(4.0, 4.0, 4.0))
                    .with_property("ChildData", Variant::BinaryString(parts.into())),
            ),
        ),
    );
    let mut tree = InstanceTree::new();
    let report = playlibre_rbx::import_place(&mut tree, &dom);
    let name = tree.get_string(find(&tree, "Cup"), Property::MeshId).unwrap();
    let (_, text) = report.files.iter().find(|(n, _)| *n == name).expect("its model is made");
    let text = String::from_utf8_lossy(text);
    let tops: Vec<f32> = text
        .lines()
        .filter_map(|l| l.strip_prefix("v "))
        .map(|l| l.split(' ').nth(1).unwrap().parse().unwrap())
        .collect();
    assert!(tops.iter().all(|y| (-2.0..=2.0).contains(y)), "{tops:?}");
    assert!(tops.contains(&1.0), "the hole's floor is at y = 1");
}

/// A union saved as its parts: a 4-stud block with a 2-stud block cut
/// from its top, as the bytes of a binary model file.
fn cup_parts() -> Vec<u8> {
    let binary = |dom: &WeakDom| {
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
        out
    };
    let block = |size: Vector3, y: f32| {
        InstanceBuilder::new("Part")
            .with_property("Size", size)
            .with_property("CFrame", CFrame::new(Vector3::new(0.0, y, 0.0), Matrix3::identity()))
    };
    let hole = binary(&WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(block(Vector3::new(2.0, 2.0, 2.0), 0.0)),
    ));
    binary(&WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(block(Vector3::new(4.0, 4.0, 4.0), 0.0)).with_child(
            InstanceBuilder::new("NegateOperation")
                .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                .with_property("CFrame", CFrame::new(Vector3::new(0.0, 2.0, 0.0), Matrix3::identity()))
                .with_property("ChildData", Variant::BinaryString(hole.into())),
        ),
    ))
}

/// The heights of a made model's corners.
fn heights(text: &[u8]) -> Vec<f32> {
    String::from_utf8_lossy(text)
        .lines()
        .filter_map(|l| l.strip_prefix("v "))
        .map(|l| l.split(' ').nth(1).unwrap().parse().unwrap())
        .collect()
}

/// Published unions keep only an asset number (as a `Content` address)
/// and, often, a single box for their collision shape: they used to come
/// out as plain blocks. Once their assets are saved beside the file (as
/// `playlibre shapes` does), they come out in their real shape, nested
/// unions included, and the file is no longer reported as missing them.
#[test]
fn online_only_unions_are_listed_then_built_from_their_saved_assets() {
    let save = |dom: &WeakDom, path: PathBuf| {
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
        std::fs::write(path, out).unwrap();
    };
    let online = |name: &str, id: &str| {
        InstanceBuilder::new("UnionOperation")
            .with_name(name)
            .with_property("Size", Vector3::new(4.0, 4.0, 4.0))
            .with_property("InitialSize", Vector3::new(4.0, 4.0, 4.0))
            .with_property(
                "Content",
                rbx_dom_weak::types::Content::from(format!("https://assets.example//asset/?id={id}")),
            )
    };
    // An arrow-like union made of another union, which is itself online.
    let nested_dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(online("Inner", "222")));
    let nested = {
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, &nested_dom, nested_dom.root().children()).unwrap();
        out
    };
    let dir = std::env::temp_dir().join(format!("online-unions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let place = dir.join("factory.rbxl");
    save(
        &WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("Workspace").with_child(online("Belt", "111")).with_child(
                    online("Outer", "333")
                        .with_property("ChildData", Variant::BinaryString(nested.clone().into())),
                ),
            ),
        ),
        place.clone(),
    );

    // Nothing saved: both shapes are listed (the outer union's own parts
    // can't be rebuilt without the inner one's), and they come out rough.
    let mut wanted = playlibre_rbx::online_union_shapes(&place).unwrap();
    wanted.sort();
    assert_eq!(wanted, ["111", "222"]);
    let (tree, report) = playlibre_rbx::open(&place).unwrap();
    assert_eq!(report.online_unions, 2, "{report:?}");
    assert!(report.summary().iter().any(|l| l.contains("playlibre shapes")));
    assert_eq!(tree.get_string(find(&tree, "Belt"), Property::MeshId).unwrap(), "rbxassetid://111");

    // The assets as served: the shape's parts in a model file.
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    let asset = |parts: Vec<u8>| {
        WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("PartOperationAsset")
                    .with_property("ChildData", Variant::BinaryString(parts.into())),
            ),
        )
    };
    assert!(playlibre_rbx::is_union_asset(&{
        let dom = asset(cup_parts());
        let mut out = Vec::new();
        rbx_binary::to_writer(&mut out, &dom, dom.root().children()).unwrap();
        out
    }));
    assert!(!playlibre_rbx::is_union_asset(b"<html>not an asset</html>"));
    save(&asset(cup_parts()), dir.join("assets/111"));
    save(&asset(cup_parts()), dir.join("assets/222"));

    assert!(playlibre_rbx::online_union_shapes(&place).unwrap().is_empty());
    let (tree, report) = playlibre_rbx::open(&place).unwrap();
    assert_eq!(report.online_unions, 0, "{report:?}");
    for name in ["Belt", "Outer"] {
        let mesh = tree.get_string(find(&tree, name), Property::MeshId).unwrap();
        let (_, text) = report.files.iter().find(|(n, _)| *n == mesh).expect("its model is made");
        let tops = heights(text);
        assert!(tops.contains(&1.0), "{name}: the hole's floor is at y = 1: {tops:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A place saved with streaming on keeps its settings, and scripts written
/// for it run: the same names, enums and values as in Studio.
#[test]
fn streaming_settings_come_across_and_scripts_use_them() {
    let dom = WeakDom::new(
        InstanceBuilder::new("DataModel")
            .with_child(
                InstanceBuilder::new("Workspace")
                    .with_property("StreamingEnabled", true)
                    .with_property("StreamingTargetRadius", 256i32)
                    .with_property("StreamingMinRadius", 32i32)
                    .with_property("StreamOutBehavior", Enum::from_u32(2)) // Opportunistic
                    .with_child(
                        InstanceBuilder::new("Model")
                            .with_name("Castle")
                            .with_property("ModelStreamingMode", Enum::from_u32(1)) // Atomic
                            .with_child(
                                InstanceBuilder::new("Part")
                                    .with_name("Gate")
                                    .with_property("CFrame", CFrame::new(Vector3::new(0.0, 4.0, 0.0), turned_y(0.0)))
                                    .with_property("Anchored", true),
                            ),
                    ),
            )
            .with_child(InstanceBuilder::new("ServerScriptService").with_child(
                InstanceBuilder::new("Script").with_name("Main").with_property(
                    "Source",
                    "print('streaming', workspace.StreamingEnabled, workspace.StreamingTargetRadius, workspace.StreamingMinRadius)\n\
                     print('out', workspace.StreamOutBehavior == Enum.StreamOutBehavior.Opportunistic)\n\
                     print('castle', workspace.Castle.ModelStreamingMode == Enum.ModelStreamingMode.Atomic)\n\
                     game.Players.PlayerAdded:Connect(function(player)\n\
                       player.ReplicationFocus = workspace.Castle.Gate\n\
                       player:RequestStreamAroundAsync(Vector3.new(0, 4, 0), 5)\n\
                       print('focus', player.ReplicationFocus.Name)\n\
                     end)",
                ),
            )),
    );
    for binary in [true, false] {
        let mut bytes = Vec::new();
        let roots = dom.root().children().to_vec();
        if binary {
            rbx_binary::to_writer(&mut bytes, &dom, &roots).unwrap();
        } else {
            rbx_xml::to_writer_default(&mut bytes, &dom, &roots).unwrap();
        }
        let read = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        let report = playlibre_rbx::import_place(&mut tree, &read);
        let skipped = format!("{:?}", report.summary());
        assert!(!skipped.contains("Streaming") && !skipped.contains("ModelStreamingMode"), "{skipped}");
        let ws = tree.workspace();
        assert_eq!(tree.get_bool(ws, Property::StreamingEnabled), Some(true));
        assert_eq!(tree.get_number(ws, Property::StreamingTargetRadius), Some(256.0));

        let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session = PlaySession::start(shared, true).unwrap();
        for _ in 0..60 {
            session.step(1.0 / 60.0, CharacterInput::default());
        }
        let log = session.take_log();
        assert!(log.iter().all(|l| l.level != LogLevel::Error), "{log:?}");
        let text: Vec<String> = log.into_iter().map(|l| l.text).collect();
        for line in ["streaming true 256 32", "out true", "castle true", "focus Gate"] {
            assert!(text.iter().any(|t| t == line), "missing {line:?} in {text:?}");
        }
    }
}

#[test]
fn fallen_parts_go_at_the_reference_height_when_the_file_leaves_it_out() {
    let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(InstanceBuilder::new("Workspace")));
    let mut tree = InstanceTree::new();
    playlibre_rbx::import_place(&mut tree, &dom);
    assert_eq!(tree.get_number(tree.workspace(), Property::FallenPartsDestroyHeight), Some(-500.0));

    let dom =
        WeakDom::new(InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("Workspace").with_property("FallenPartsDestroyHeight", -50.0f32),
        ));
    let mut tree = InstanceTree::new();
    playlibre_rbx::import_place(&mut tree, &dom);
    assert_eq!(tree.get_number(tree.workspace(), Property::FallenPartsDestroyHeight), Some(-50.0));
}

/// A place that allows web requests keeps that game setting; one that
/// doesn't (or says nothing) stays off.
#[test]
fn web_request_setting_comes_across() {
    for allowed in [Some(true), Some(false), None] {
        let mut http = InstanceBuilder::new("HttpService");
        if let Some(on) = allowed {
            http = http.with_property("HttpEnabled", on);
        }
        let dom = WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(InstanceBuilder::new("Workspace")).with_child(http),
        );
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let read = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        playlibre_rbx::import_place(&mut tree, &read);
        let kept = tree.get_extra(tree.workspace(), playlibre_script::web::HTTP_ENABLED).unwrap();
        assert_eq!(kept, allowed.filter(|on| *on).map(PropertyValue::Bool), "{allowed:?}");
    }
}

#[test]
fn conveyor_speeds_and_root_priorities_open() {
    let part = |anchored: bool| {
        InstanceBuilder::new("Part")
            .with_name(if anchored { "Belt" } else { "Loose" })
            .with_property("Anchored", anchored)
            .with_property("Velocity", Vector3::new(10.0, 0.0, 0.0))
            .with_property("RootPriority", if anchored { 0 } else { 5 })
    };
    let dom = WeakDom::new(
        InstanceBuilder::new("DataModel")
            .with_child(InstanceBuilder::new("Workspace").with_children([part(true), part(false)])),
    );
    let path = std::env::temp_dir().join(format!("playlibre-belt-{}.rbxl", std::process::id()));
    rbx_binary::to_writer(std::fs::File::create(&path).unwrap(), &dom, dom.root().children()).unwrap();
    let (tree, _) = playlibre_rbx::open(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let belt = |name: &str| tree.get_extra(find(&tree, name), playlibre_script::names::BELT).unwrap();
    assert_eq!(belt("Belt"), Some(PropertyValue::Vec3(playlibre_instance::Vec3::new(10.0, 0.0, 0.0))));
    assert_eq!(belt("Loose"), None);
    let priority = |name: &str| playlibre_instance::physical::root_priority(&tree, find(&tree, name));
    assert_eq!((priority("Belt"), priority("Loose")), (0, 5));
}

#[test]
fn gradients_corners_and_hinges_come_across_whole() {
    use playlibre_instance::{Color3, curves};
    let xml = r#"<roblox version="4">
        <Item class="Folder" referent="A"><Properties><string name="Name">Looks</string></Properties>
        <Item class="UIGradient" referent="B"><Properties>
            <string name="Name">G</string>
            <ColorSequence name="Color">0 1 0 0 0 0.5 0 1 0 0 1 0 0 1 0 </ColorSequence>
            <NumberSequence name="Transparency">0 1 0 0.5 0 0 1 1 0 </NumberSequence>
        </Properties></Item>
        <Item class="Part" referent="P"><Properties>
            <string name="Name">Door</string>
            <CoordinateFrame name="PivotOffset"><X>-2</X><Y>0</Y><Z>0</Z>
                <R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12>
                <R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
        </Properties></Item>
        <Item class="UICorner" referent="D"><Properties>
            <string name="Name">K</string>
            <UDim name="TopLeftRadius"><S>0</S><O>12</O></UDim>
            <UDim name="TopRightRadius"><S>0</S><O>12</O></UDim>
            <UDim name="BottomLeftRadius"><S>0</S><O>0</O></UDim>
            <UDim name="BottomRightRadius"><S>0</S><O>12</O></UDim>
        </Properties></Item>
        </Item></roblox>"#;
    let path = std::env::temp_dir().join(format!("playlibre-curves-{}.rbxmx", std::process::id()));
    std::fs::write(&path, xml).unwrap();
    let (tree, report) = playlibre_rbx::open(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let gradient = find(&tree, "G");
    let colours = curves::colour_sequence(&tree, gradient, "Color").unwrap();
    assert_eq!(curves::colour_at(&colours, 0.5), Color3::new(0.0, 1.0, 0.0), "{report:?}");
    // A door hinged at its edge.
    let hinge = tree.get_extra(find(&tree, "Door"), "PivotOffset").unwrap().unwrap();
    assert_eq!(playlibre_instance::rich_cframe(&hinge).unwrap().pos.x, -2.0);
    let corner = find(&tree, "K");
    let own = playlibre_script::names::CORNER_RADII.map(|n| tree.get_extra(corner, n).unwrap().is_some());
    assert_eq!(own, [false, false, false, true]);
}
