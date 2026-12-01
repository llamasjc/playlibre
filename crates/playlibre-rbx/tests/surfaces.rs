//! Surface appearances and material variants come across from files (both
//! kinds), the renderer's lookup finds them, and scripts see them as the
//! public API docs describe.

use playlibre_engine::session::PlaySession;
use playlibre_engine::{CharacterInput, LogLevel};
use playlibre_instance::surface::{SurfaceAlpha, Variants, surface_of};
use playlibre_instance::{ClassKind, InstanceTree};

const PLACE: &str = r#"<roblox version="4">
<Item class="Workspace" referent="RBX0"><Properties></Properties>
  <Item class="MeshPart" referent="RBX1"><Properties>
    <string name="Name">Statue</string>
    <Content name="MeshId"><url>rbxassetid://9</url></Content>
  </Properties>
    <Item class="SurfaceAppearance" referent="RBX2"><Properties>
      <string name="Name">Look</string>
      <Content name="ColorMap"><url>rbxassetid://11</url></Content>
      <Content name="NormalMap"><url>rbxassetid://12</url></Content>
      <Content name="MetalnessMap"><url>rbxassetid://13</url></Content>
      <Content name="RoughnessMap"><url>rbxassetid://14</url></Content>
      <token name="AlphaMode">1</token>
      <Color3 name="Color"><R>1</R><G>0.5</G><B>0</B></Color3>
    </Properties></Item>
  </Item>
  <Item class="Part" referent="RBX3"><Properties>
    <string name="Name">Floor</string>
    <string name="MaterialVariantSerialized">Tiles</string>
  </Properties></Item>
  <Item class="Part" referent="RBX4"><Properties>
    <string name="Name">Plank</string>
    <token name="Material">512</token>
  </Properties></Item>
</Item>
<Item class="MaterialService" referent="RBX5"><Properties>
  <string name="WoodName">OldWood</string>
</Properties>
  <Item class="MaterialVariant" referent="RBX6"><Properties>
    <string name="Name">Tiles</string>
    <Content name="ColorMap"><url>rbxassetid://21</url></Content>
    <float name="StudsPerTile">4</float>
  </Properties></Item>
  <Item class="Folder" referent="RBX7"><Properties><string name="Name">More</string></Properties>
    <Item class="MaterialVariant" referent="RBX8"><Properties>
      <string name="Name">OldWood</string>
      <token name="BaseMaterial">512</token>
      <Content name="RoughnessMap"><url>rbxassetid://31</url></Content>
    </Properties></Item>
  </Item>
</Item>
<Item class="ServerScriptService" referent="RBX9"><Properties></Properties>
  <Item class="Script" referent="RBX10"><Properties>
    <string name="Name">Check</string>
    <ProtectedString name="Source"><![CDATA[
local ms = game:GetService("MaterialService")
local tiles = ms:GetMaterialVariant(Enum.Material.Plastic, "Tiles")
print("variant", tiles and tiles.ClassName, tiles and tiles.StudsPerTile, tiles and tiles.ColorMap)
print("wrong material", ms:GetMaterialVariant(Enum.Material.Wood, "Tiles"))
print("nested", ms:GetMaterialVariant(Enum.Material.Wood, "OldWood") ~= nil)
print("override", ms:GetBaseMaterialOverride(Enum.Material.Wood), ms:GetBaseMaterialOverride(Enum.Material.Plastic) == "")
ms:SetBaseMaterialOverride(Enum.Material.Plastic, "Tiles")
print("set", ms:GetBaseMaterialOverride(Enum.Material.Plastic))
print("part", workspace.Floor.MaterialVariant)
local look = workspace.Statue.Look
print("look", look.ClassName, look.ColorMap, look.AlphaMode == Enum.AlphaMode.Transparency)
local made = Instance.new("MaterialVariant")
made.Name = "Made"
made.BaseMaterial = Enum.Material.Brick
made.ColorMap = "rbxassetid://41"
made.Parent = ms
print("made", ms:GetMaterialVariant(Enum.Material.Brick, "Made") == made)
local sa = Instance.new("SurfaceAppearance")
print("defaults", sa.Color == Color3.new(1, 1, 1), sa.AlphaMode == Enum.AlphaMode.Overlay)
]]></ProtectedString>
  </Properties></Item>
</Item>
</roblox>"#;

fn find(tree: &InstanceTree, name: &str) -> playlibre_instance::InstanceId {
    tree.descendants(tree.root())
        .unwrap()
        .into_iter()
        .find(|id| tree.name(*id) == Ok(name))
        .unwrap_or_else(|| panic!("no {name}"))
}

fn both_ways() -> Vec<(&'static str, Vec<u8>)> {
    let dom = playlibre_rbx::read_dom(PLACE.as_bytes()).unwrap();
    let mut binary = Vec::new();
    rbx_binary::to_writer(&mut binary, &dom, dom.root().children()).unwrap();
    vec![("xml", PLACE.as_bytes().to_vec()), ("binary", binary)]
}

#[test]
fn files_give_parts_their_surfaces() {
    for (kind, bytes) in both_ways() {
        let dom = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        let report = playlibre_rbx::import_place(&mut tree, &dom);
        assert!(report.skipped_services.is_empty(), "{kind}: {:?}", report.skipped_services);
        let service = tree.service(ClassKind::MaterialService).unwrap();
        assert!(tree.descendants(service).unwrap().len() >= 3, "{kind}");
        let variants = Variants::gather(&tree);

        let statue = surface_of(&tree, find(&tree, "Statue"), &variants).expect(kind);
        assert_eq!(statue.color_map, "rbxassetid://11", "{kind}");
        assert_eq!(statue.normal_map, "rbxassetid://12", "{kind}");
        assert_eq!(statue.metalness_map, "rbxassetid://13", "{kind}");
        assert_eq!(statue.roughness_map, "rbxassetid://14", "{kind}");
        assert_eq!(statue.alpha, SurfaceAlpha::Transparency, "{kind}");
        assert!((statue.tint.g - 0.5).abs() < 0.01, "{kind}: {:?}", statue.tint);

        let floor = surface_of(&tree, find(&tree, "Floor"), &variants).expect(kind);
        assert_eq!(
            (floor.color_map.as_str(), floor.studs_per_tile),
            ("rbxassetid://21", Some(4.0)),
            "{kind}"
        );
        // A wood part naming nothing uses the service's wood override.
        let plank = surface_of(&tree, find(&tree, "Plank"), &variants).expect(kind);
        assert_eq!(plank.roughness_map, "rbxassetid://31", "{kind}");
    }
}

#[test]
fn scripts_use_the_material_service() {
    for (kind, bytes) in both_ways() {
        let dom = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        playlibre_rbx::import_place(&mut tree, &dom);
        let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session = PlaySession::start(shared.clone(), true).unwrap();
        for _ in 0..5 {
            session.step(1.0 / 60.0, CharacterInput::default());
        }
        let log = session.take_log();
        assert!(log.iter().all(|l| l.level != LogLevel::Error), "{kind}: {log:?}");
        let text: Vec<String> = log.into_iter().map(|l| l.text).collect();
        for line in [
            "variant MaterialVariant 4 rbxassetid://21",
            "wrong material nil",
            "nested true",
            "override OldWood true",
            "set Tiles",
            "part Tiles",
            "look SurfaceAppearance rbxassetid://11 true",
            "made true",
            "defaults true true",
        ] {
            assert!(text.iter().any(|t| t == line), "{kind}: missing {line:?} in {text:?}");
        }
        // The script's override and new variant reach the renderer's lookup.
        let tree = shared.borrow();
        let variants = Variants::gather(&tree);
        let made = variants.find(playlibre_instance::Material::Brick, "Made");
        assert!(made.is_some(), "{kind}");
        let floor = find(&tree, "Floor");
        assert!(surface_of(&tree, floor, &variants).is_some(), "{kind}");
    }
}
