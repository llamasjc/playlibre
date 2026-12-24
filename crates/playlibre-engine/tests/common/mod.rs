//! What several of these tests build or draw.
#![allow(dead_code)]

use std::io::Write;

use playlibre_engine::CharacterInput;
use playlibre_engine::character::Character;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

pub const DT: f32 = 1.0 / 60.0;

pub fn part(tree: &mut InstanceTree, name: &str, pos: Vec3, size: Vec3, anchored: bool) -> InstanceId {
    let id = tree.create(ClassKind::Part, name).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
    tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(id, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
    id
}

pub fn part_of(tree: &mut InstanceTree, class: ClassKind, name: &str, pos: Vec3, size: Vec3) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
    tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    id
}

pub fn session() -> PlaySession {
    let mut tree = InstanceTree::new();
    part_of(&mut tree, ClassKind::Part, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let spawn = part_of(
        &mut tree,
        ClassKind::SpawnLocation,
        "Spawn",
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::new(6.0, 1.0, 6.0),
    );
    tree.set(spawn, Property::SpawnShield, PropertyValue::Number(0.0)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    session
}

pub fn png(side: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let mut crc = !0u32;
        for b in &out[start..] {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        out.extend((!crc).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..side {
        raw.push(0);
        for x in 0..side {
            raw.extend(pixel(x, y));
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw).unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(side.to_be_bytes());
    header.extend(side.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &z.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

pub fn tail_mesh() -> Vec<u8> {
    use rbx_mesh::mesh::*;
    let (rings, sides) = (8u32, 8u32);
    let mut vertices = Vec::new();
    let mut envelopes = Vec::new();
    for r in 0..=rings {
        let y = 4.0 * r as f32 / rings as f32;
        let tip = ((y - 1.5) / 1.0).clamp(0.0, 1.0);
        for s in 0..sides {
            let a = std::f32::consts::TAU * s as f32 / sides as f32;
            let (x, z) = (a.cos() * 0.5, a.sin() * 0.5);
            vertices.push(Vertex2 {
                pos: [x, y, z],
                norm: [a.cos(), 0.0, a.sin()],
                tex: [s as f32 / sides as f32, y / 4.0],
                tangent: [0; 4],
                color: [255; 4],
            });
            let w = (tip * 255.0).round() as u8;
            envelopes.push(Envelope4 { bones: [0, 1, 0, 0], weights: [255 - w, w, 0, 0] });
        }
    }
    let mut faces = Vec::new();
    for r in 0..rings {
        for s in 0..sides {
            let at = |r: u32, s: u32| VertexId2(r * sides + s % sides);
            let (a, b, c, d) = (at(r, s), at(r, s + 1), at(r + 1, s), at(r + 1, s + 1));
            faces.push(Face2([at(r, s), at(r + 1, s), at(r, s + 1)]));
            faces.push(Face2([b, c, d]));
            let _ = a;
        }
    }
    let cframe = |y: f32| CFrame4 {
        r00: 1.0,
        r01: 0.0,
        r02: 0.0,
        r10: 0.0,
        r11: 1.0,
        r12: 0.0,
        r20: 0.0,
        r21: 0.0,
        r22: 1.0,
        x: 0.0,
        y,
        z: 0.0,
    };
    let names = b"Root\0Tip\0".to_vec();
    let bones = vec![
        Bone4 {
            bone_name_pos: 0,
            parent: BoneId4::new(None),
            lod_parent: BoneId4::new(None),
            cull_distance: 0.0,
            cframe: cframe(0.0),
        },
        Bone4 {
            bone_name_pos: 5,
            parent: BoneId4::new(Some(0)),
            lod_parent: BoneId4::new(None),
            cull_distance: 0.0,
            cframe: cframe(2.0),
        },
    ];
    let mut list: [BoneId4; 26] = std::array::from_fn(|_| BoneId4::new(None));
    list[0] = BoneId4::new(Some(0));
    list[1] = BoneId4::new(Some(1));
    let subsets = vec![Subset4 {
        faces_offset: 0,
        faces_len: faces.len() as u32,
        vertices_offset: 0,
        vertices_len: vertices.len() as u32,
        bone_count: 2,
        bones: list,
    }];
    let mesh = Mesh4 {
        revision: Revision4::Version400,
        lod_type: LodType4::None,
        lod_hq_count: 0,
        _padding: 0,
        vertices,
        envelopes,
        faces,
        lods: vec![],
        bones,
        bone_names: names,
        subsets,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    binrw::BinWrite::write(&mesh, &mut out).unwrap();
    out.into_inner()
}

pub fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

pub fn code(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str, source: &str) {
    let id = add(tree, class, parent, name);
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
}

pub fn dress(tree: &mut InstanceTree, c: &Character) {
    for (class, key, file) in
        [(ClassKind::Shirt, "ShirtTemplate", "shirt.png"), (ClassKind::Pants, "PantsTemplate", "pants.png")]
    {
        let id = tree.create(class, "Clothes").unwrap();
        tree.set_parent(id, Some(c.model)).unwrap();
        tree.set_extra(id, key, Some(PropertyValue::String(file.into()))).unwrap();
    }
    let tshirt = tree.create(ClassKind::Other, "Shirt Graphic").unwrap();
    tree.set(tshirt, Property::OtherClass, PropertyValue::String("ShirtGraphic".into())).unwrap();
    tree.set_parent(tshirt, Some(c.model)).unwrap();
    tree.set_extra(tshirt, "Graphic", Some(PropertyValue::String("sun.png".into()))).unwrap();
}

pub fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub fn resident_mib() -> f64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: f64 = statm.split_whitespace().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0.0);
    pages * 4096.0 / (1024.0 * 1024.0)
}
