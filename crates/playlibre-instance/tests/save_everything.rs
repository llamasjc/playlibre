//! Every property of every class the editor can make comes back from a
//! saved place as it was.

use playlibre_instance::{
    ClassKind, Color3, InstanceTree, Property, PropertyValue, UDim, UDim2, Vec2, Vec3, place,
};

/// Values to try for a property that starts as `start`.
fn others(start: &PropertyValue) -> Vec<PropertyValue> {
    let inf = f32::INFINITY;
    match start {
        PropertyValue::Bool(b) => vec![PropertyValue::Bool(!b)],
        PropertyValue::Number(n) => vec![
            PropertyValue::Number(n + 1.0),
            PropertyValue::Number(0.37),
            PropertyValue::Number(f64::INFINITY),
            PropertyValue::Number(f64::NEG_INFINITY),
        ],
        PropertyValue::String(_) => vec![
            PropertyValue::String("a \"quoted\"\n\tline \u{1F600} \u{0}".into()),
            PropertyValue::String(String::new()),
        ],
        PropertyValue::Vec3(_) => vec![
            PropertyValue::Vec3(Vec3::new(1.37, -2.5, 1e-9)),
            PropertyValue::Vec3(Vec3::new(inf, inf, inf)),
            PropertyValue::Vec3(Vec3::new(0.0, -inf, 3.0)),
        ],
        PropertyValue::Color3(_) => vec![PropertyValue::Color3(Color3::new(0.1, 0.25, 0.9))],
        PropertyValue::Enum(e) => e.kind().items().iter().map(|e| PropertyValue::Enum(*e)).collect(),
        PropertyValue::Ref(_) => vec![],
        PropertyValue::Vec2(_) => vec![PropertyValue::Vec2(Vec2::new(0.25, inf))],
        PropertyValue::UDim2(_) => vec![PropertyValue::UDim2(UDim2::new(0.1, 2.0, 0.3, inf))],
        PropertyValue::UDim(_) => vec![PropertyValue::UDim(UDim::new(0.1, inf))],
    }
}

#[test]
fn every_property_survives_saving() {
    let mut lost = Vec::new();
    for &class in ClassKind::ALL {
        for &property in class.properties() {
            let Some(start) = class.default_value(property) else { continue };
            for value in others(&start) {
                // Where a part is and how big it is always has an end.
                if !place::may_be_endless(property)
                    && matches!(value, PropertyValue::Vec3(v) if !(v.x + v.y + v.z).is_finite())
                {
                    continue;
                }
                let mut tree = InstanceTree::new();
                let ws = tree.workspace();
                let id = match tree.service(class) {
                    Some(id) => id,
                    None if class.is_user_creatable() => {
                        let id = tree.create(class, "Thing").unwrap();
                        tree.set_parent(id, Some(ws)).unwrap();
                        id
                    }
                    None => continue,
                };
                if class.is_service() && property == Property::Name {
                    continue;
                }
                tree.set(id, property, value).unwrap();
                let want = tree.get(id, property).unwrap();
                if matches!(want, PropertyValue::Number(n) if n.is_nan()) {
                    continue;
                }
                let text = place::save(&tree).unwrap();
                let (back, report) = match place::load(&text) {
                    Ok(done) => done,
                    Err(e) => {
                        lost.push(format!("{class:?}.{property:?} = {want:?}: {e}"));
                        continue;
                    }
                };
                let id = back.service(class).unwrap_or_else(|| back.children(back.workspace()).unwrap()[0]);
                let got = back.get(id, property).unwrap();
                if got != want || !report.warnings.is_empty() {
                    lost.push(format!("{class:?}.{property:?} = {want:?}: {got:?} {:?}", report.warnings));
                }
            }
        }
    }
    assert!(lost.is_empty(), "{} lost, such as {:#?}", lost.len(), &lost[..lost.len().min(12)]);
}

#[test]
fn attributes_without_an_end_survive_saving() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let values = [
        PropertyValue::Number(f64::INFINITY),
        PropertyValue::Number(f64::NEG_INFINITY),
        PropertyValue::Vec3(Vec3::new(f32::INFINITY, 1.0, f32::NEG_INFINITY)),
        PropertyValue::String("inf".into()),
    ];
    for (i, value) in values.iter().enumerate() {
        tree.set_attribute(ws, &format!("a{i}"), Some(value.clone())).unwrap();
        tree.set_extra(ws, &format!("e{i}"), Some(value.clone())).unwrap();
    }
    let (back, report) = place::load(&place::save(&tree).unwrap()).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    for (i, value) in values.iter().enumerate() {
        let ws = back.workspace();
        assert_eq!(back.get_attribute(ws, &format!("a{i}")).unwrap().as_ref(), Some(value));
        assert_eq!(back.get_extra(ws, &format!("e{i}")).unwrap().as_ref(), Some(value));
    }
}

/// Only the two script folders of StarterPlayer are there from the start.
#[test]
fn things_of_one_class_beside_the_starter_scripts_all_survive() {
    let mut tree = InstanceTree::new();
    let starter = tree.service(ClassKind::StarterPlayer).unwrap();
    for name in ["One", "Two"] {
        let folder = tree.create(ClassKind::Folder, name).unwrap();
        tree.set_parent(folder, Some(starter)).unwrap();
    }
    let (back, _) = place::load(&place::save(&tree).unwrap()).unwrap();
    let starter = back.service(ClassKind::StarterPlayer).unwrap();
    let names: Vec<_> = back.children(starter).unwrap().iter().map(|c| back.name(*c).unwrap()).collect();
    assert_eq!(names, ["StarterPlayerScripts", "StarterCharacterScripts", "One", "Two"]);
}
