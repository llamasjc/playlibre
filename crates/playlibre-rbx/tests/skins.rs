use playlibre_instance::skin::{self, Follow};
use playlibre_instance::{InstanceTree, Property};

const PLACE: &str = r#"<roblox version="4">
<Item class="Workspace" referent="RBX0"><Properties></Properties>
  <Item class="Model" referent="RBX1"><Properties><string name="Name">Rig</string></Properties>
    <Item class="MeshPart" referent="RBX2"><Properties>
      <string name="Name">Body</string>
      <Content name="MeshId"><url>rbxassetid://5</url></Content>
      <CoordinateFrame name="CFrame"><X>0</X><Y>3</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
    </Properties>
      <Item class="Bone" referent="RBX3"><Properties>
        <string name="Name">Hips</string>
        <CoordinateFrame name="CFrame"><X>0</X><Y>-1</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
      </Properties>
        <Item class="Bone" referent="RBX4"><Properties>
          <string name="Name">Spine</string>
          <CoordinateFrame name="CFrame"><X>0</X><Y>1.5</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
        </Properties></Item>
      </Item>
    </Item>
    <Item class="Accessory" referent="RBX5"><Properties><string name="Name">Jacket</string></Properties>
      <Item class="MeshPart" referent="RBX6"><Properties>
        <string name="Name">Handle</string>
        <Content name="MeshId"><url>rbxassetid://6</url></Content>
      </Properties>
        <Item class="WrapLayer" referent="RBX7"><Properties>
          <int name="Order">3</int>
          <float name="Puffiness">1</float>
        </Properties></Item>
      </Item>
    </Item>
  </Item>
</Item>
</roblox>"#;

fn find(tree: &InstanceTree, name: &str) -> playlibre_instance::InstanceId {
    tree.descendants(tree.root())
        .unwrap()
        .into_iter()
        .find(|id| tree.name(*id) == Ok(name))
        .unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn files_bring_bones_and_layered_clothing() {
    let dom = playlibre_rbx::read_dom(PLACE.as_bytes()).unwrap();
    let mut binary = Vec::new();
    rbx_binary::to_writer(&mut binary, &dom, dom.root().children()).unwrap();
    for (kind, bytes) in [("xml", PLACE.as_bytes().to_vec()), ("binary", binary)] {
        let dom = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        playlibre_rbx::import_place(&mut tree, &dom);
        let (hips, spine) = (find(&tree, "Hips"), find(&tree, "Spine"));
        assert!(skin::is_bone(&tree, hips) && skin::is_bone(&tree, spine), "{kind}");
        let at = skin::bone_world(&tree, spine, true).pos;
        assert!((at.y - 3.5).abs() < 1e-4, "{kind}: {at:?}");
        let jacket = find(&tree, "Handle");
        let names = ["Spine".to_owned(), "Hips".to_owned(), "Tail".to_owned()];
        assert_eq!(
            skin::bind(&tree, jacket, &names),
            vec![Follow::Bone(spine), Follow::Bone(hips), Follow::Rest],
            "{kind}"
        );
        let lift = skin::layer_lift(&tree, jacket).expect(kind);
        assert!((lift - 4.0 * skin::LAYER_GAP).abs() < 1e-5, "{kind}: {lift}");
        assert_eq!(tree.get_str(jacket, Property::MeshId), Some("rbxassetid://6"), "{kind}");
    }
}
