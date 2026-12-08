//! Sounds kept in the sound service come across from files (both kinds)
//! into a real SoundService, are heard the same everywhere, and take their
//! sound group's volume.

use playlibre_instance::{ClassKind, InstanceTree, PropertyValue};

const PLACE: &str = r#"<roblox version="4">
<Item class="Workspace" referent="RBX0"><Properties></Properties></Item>
<Item class="SoundService" referent="RBX1"><Properties>
  <float name="RolloffScale">2</float>
</Properties>
  <Item class="SoundGroup" referent="RBX2"><Properties>
    <string name="Name">Effects</string>
    <float name="Volume">0.25</float>
  </Properties>
    <Item class="Sound" referent="RBX3"><Properties>
      <string name="Name">Click</string>
      <Content name="SoundId"><url>playlibre://chime</url></Content>
      <float name="Volume">1</float>
      <bool name="Playing">true</bool>
      <Ref name="SoundGroup">RBX2</Ref>
    </Properties></Item>
  </Item>
  <Item class="Sound" referent="RBX4"><Properties>
    <string name="Name">Music</string>
    <Content name="SoundId"><url>playlibre://chime</url></Content>
    <float name="Volume">0.7</float>
    <bool name="Playing">true</bool>
    <bool name="Looped">true</bool>
  </Properties></Item>
</Item>
<Item class="ReplicatedStorage" referent="RBX5"><Properties></Properties>
  <Item class="Sound" referent="RBX6"><Properties>
    <string name="Name">Template</string>
    <Content name="SoundId"><url>playlibre://chime</url></Content>
    <bool name="Playing">true</bool>
  </Properties></Item>
</Item>
</roblox>"#;

fn both_ways() -> Vec<(&'static str, Vec<u8>)> {
    let dom = playlibre_rbx::read_dom(PLACE.as_bytes()).unwrap();
    let mut binary = Vec::new();
    rbx_binary::to_writer(&mut binary, &dom, dom.root().children()).unwrap();
    vec![("xml", PLACE.as_bytes().to_vec()), ("binary", binary)]
}

#[test]
fn sound_service_sounds_are_heard_everywhere() {
    for (kind, bytes) in both_ways() {
        let dom = playlibre_rbx::read_dom(&bytes).unwrap();
        let mut tree = InstanceTree::new();
        let report = playlibre_rbx::import_place(&mut tree, &dom);
        assert!(report.skipped_services.is_empty(), "{kind}: {:?}", report.skipped_services);
        let service = tree.service(ClassKind::SoundService).unwrap();
        assert_eq!(tree.get_extra(service, "RolloffScale"), Ok(Some(PropertyValue::Number(2.0))), "{kind}");
        let storage = tree.service(ClassKind::ReplicatedStorage).unwrap();
        assert!(tree.find_first_child(storage, "Music").unwrap().is_none(), "{kind}: not in storage");

        let heard = playlibre_engine::sounds::audible_sounds(&tree, None);
        let names: Vec<(String, f32, bool)> = heard
            .iter()
            .map(|(id, s)| (tree.name(*id).unwrap().to_owned(), s.volume, s.position.is_none()))
            .collect();
        assert_eq!(names.len(), 2, "{kind}: only the service's two, not storage's: {names:?}");
        let get =
            |n: &str| names.iter().find(|(name, ..)| name == n).unwrap_or_else(|| panic!("{kind}: {n}"));
        let (_, music, flat) = get("Music");
        assert!(*flat && (music - 0.7).abs() < 1e-5, "{kind}: {names:?}");
        let (_, click, flat) = get("Click");
        assert!(*flat && (click - 0.25).abs() < 1e-5, "{kind}: in its group: {names:?}");
    }
}
