use playlibre_instance::Vec3;

use crate::{ARM_SIZE, ARM_TOP, HEAD_AT, HIP, LEG_SIZE, SHOULDER, TORSO_AT};

pub const BODY: &str = "playlibre://body";
pub const SHIRT: &str = "playlibre://body/shirt";
pub const SLEEVES: &str = "playlibre://body/sleeves";
pub const PANTS: &str = "playlibre://body/pants";

pub const MIDDLE: Vec3 = Vec3::new(0.0, 0.6, 0.0);
pub const SIZE: Vec3 = Vec3::new(4.4, 5.4, 1.6);

pub const BONES: [&str; 6] = ["Torso", "Head", "Left Arm", "Right Arm", "Left Leg", "Right Leg"];
const TORSO: u16 = 0;
const HEAD: u16 = 1;
const LEFT_ARM: u16 = 2;
const RIGHT_ARM: u16 = 3;
const LEFT_LEG: u16 = 4;
const RIGHT_LEG: u16 = 5;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkinMesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub bones: Vec<(String, Vec3)>,
}

fn flip(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, v.z)
}

fn arm_at() -> Vec3 {
    SHOULDER - Vec3::new(0.0, ARM_SIZE.y * 0.5 - ARM_TOP, 0.0)
}

fn leg_at() -> Vec3 {
    HIP - Vec3::new(0.0, LEG_SIZE.y * 0.5, 0.0)
}

pub fn bone_rest(bone: u16) -> Vec3 {
    let at = match bone {
        TORSO => TORSO_AT,
        HEAD => HEAD_AT,
        LEFT_ARM => flip(arm_at()),
        RIGHT_ARM => arm_at(),
        LEFT_LEG => flip(leg_at()),
        _ => leg_at(),
    };
    at - MIDDLE
}

#[derive(Clone, Copy)]
struct Shape {
    at: Vec3,
    half: Vec3,
    round: f32,
    bone: u16,
    top: Option<(u16, f32, f32)>,
    bottom: Option<(u16, f32, f32)>,
}

const ROUND: usize = 20;
const ROWS: usize = 18;

fn spow(x: f32, p: f32) -> f32 {
    x.signum() * x.abs().powf(p)
}

impl Shape {
    fn add(&self, mesh: &mut SkinMesh, from: f32, to: f32) {
        let e = 2.0 / self.round;
        let first = mesh.positions.len() as u32;
        let rows = ((to - from) * ROWS as f32).ceil().max(1.0) as usize;
        for r in 0..=rows {
            let t = from + (to - from) * r as f32 / rows as f32;
            let phi = std::f32::consts::PI * t;
            let (sy, cy) = (phi.sin(), phi.cos());
            for c in 0..=ROUND {
                let a = std::f32::consts::TAU * c as f32 / ROUND as f32;
                let (sa, ca) = (a.sin(), a.cos());
                let unit = Vec3::new(spow(sy, e) * spow(ca, e), spow(cy, e), spow(sy, e) * spow(sa, e));
                let p = Vec3::new(unit.x * self.half.x, unit.y * self.half.y, unit.z * self.half.z);
                let g = |u: f32, h: f32| spow(u, self.round - 1.0) / h;
                let n = Vec3::new(g(unit.x, self.half.x), g(unit.y, self.half.y), g(unit.z, self.half.z))
                    .normalize_or_zero();
                let n = if n.length() > 0.5 { n } else { Vec3::new(0.0, cy.signum(), 0.0) };
                let (joints, weights) = self.weights(p.y);
                mesh.positions.push(self.at + p - MIDDLE);
                mesh.normals.push(n);
                mesh.uvs.push([c as f32 / ROUND as f32, t]);
                mesh.joints.push(joints);
                mesh.weights.push(weights);
            }
        }
        let w = ROUND as u32 + 1;
        for r in 0..rows as u32 {
            for c in 0..ROUND as u32 {
                let a = first + r * w + c;
                let (b, d, e) = (a + 1, a + w, a + w + 1);
                mesh.indices.extend([a, b, d, b, e, d]);
            }
        }
    }

    fn weights(&self, y: f32) -> ([u16; 4], [f32; 4]) {
        let blend = |end: Option<(u16, f32, f32)>, from_end: f32| {
            end.map(|(other, reach, most)| {
                let k = (1.0 - from_end / reach).clamp(0.0, 1.0);
                (other, k * k * (3.0 - 2.0 * k) * most)
            })
        };
        let top = blend(self.top, self.half.y - y);
        let bottom = blend(self.bottom, y + self.half.y);
        match top.or(bottom) {
            Some((other, w)) if w > 0.0 => ([self.bone, other, 0, 0], [1.0 - w, w, 0.0, 0.0]),
            _ => ([self.bone, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        }
    }
}

fn shapes() -> [Shape; 7] {
    let limb = |at: Vec3, half: Vec3, bone: u16| Shape {
        at,
        half,
        round: 3.0,
        bone,
        top: Some((TORSO, 0.7, 0.5)),
        bottom: None,
    };
    let arm = Vec3::new(0.38, ARM_SIZE.y * 0.5, 0.42);
    let leg = Vec3::new(0.46, LEG_SIZE.y * 0.5 + 0.02, 0.5);
    [
        Shape {
            at: TORSO_AT + Vec3::new(0.0, 0.02, 0.0),
            half: Vec3::new(1.05, 0.98, 0.54),
            round: 3.2,
            bone: TORSO,
            top: None,
            bottom: None,
        },
        Shape {
            at: HEAD_AT,
            half: Vec3::new(0.72, 0.72, 0.7),
            round: 2.6,
            bone: HEAD,
            top: None,
            bottom: Some((TORSO, 0.35, 0.3)),
        },
        Shape {
            at: Vec3::new(0.0, 1.9, 0.0),
            half: Vec3::new(0.3, 0.25, 0.3),
            round: 2.0,
            bone: HEAD,
            top: None,
            bottom: Some((TORSO, 0.5, 1.0)),
        },
        limb(flip(arm_at()), arm, LEFT_ARM),
        limb(arm_at(), arm, RIGHT_ARM),
        limb(flip(leg_at()), leg, LEFT_LEG),
        limb(leg_at(), leg, RIGHT_LEG),
    ]
}

fn with_bones(mut mesh: SkinMesh) -> SkinMesh {
    mesh.bones = BONES.iter().enumerate().map(|(i, n)| ((*n).to_owned(), bone_rest(i as u16))).collect();
    mesh
}

pub fn body() -> SkinMesh {
    let mut mesh = SkinMesh::default();
    for shape in shapes() {
        shape.add(&mut mesh, 0.0, 1.0);
    }
    with_bones(mesh)
}

pub fn shirt(sleeves: bool) -> SkinMesh {
    let [torso, _, _, left, right, ..] = shapes();
    let mut mesh = SkinMesh::default();
    torso.add(&mut mesh, 0.0, 0.85);
    let to = if sleeves { 0.92 } else { 0.38 };
    left.add(&mut mesh, 0.0, to);
    right.add(&mut mesh, 0.0, to);
    with_bones(mesh)
}

pub fn pants() -> SkinMesh {
    let [torso, _, _, _, _, left, right] = shapes();
    let mut mesh = SkinMesh::default();
    torso.add(&mut mesh, 0.62, 1.0);
    left.add(&mut mesh, 0.0, 0.97);
    right.add(&mut mesh, 0.0, 0.97);
    with_bones(mesh)
}

pub fn mesh(name: &str) -> Option<SkinMesh> {
    match name.trim() {
        BODY => Some(body()),
        SHIRT => Some(shirt(false)),
        SLEEVES => Some(shirt(true)),
        PANTS => Some(pants()),
        _ => None,
    }
}

pub fn is_builtin(name: &str) -> bool {
    matches!(name.trim(), BODY | SHIRT | SLEEVES | PANTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_corner_has_weights_that_add_up() {
        for name in [BODY, SHIRT, SLEEVES, PANTS] {
            let m = mesh(name).unwrap();
            assert_eq!(m.positions.len(), m.weights.len());
            assert_eq!(m.bones.len(), BONES.len());
            assert!(m.indices.iter().all(|i| (*i as usize) < m.positions.len()));
            for (j, w) in m.joints.iter().zip(&m.weights) {
                assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
                assert!(j.iter().all(|j| (*j as usize) < BONES.len()));
            }
            assert!(m.normals.iter().all(|n| (n.length() - 1.0).abs() < 1e-3));
        }
    }

    #[test]
    fn the_body_fits_its_box() {
        let m = body();
        let half = SIZE * 0.5;
        for p in &m.positions {
            assert!(p.x.abs() <= half.x && p.y.abs() <= half.y && p.z.abs() <= half.z, "{p:?}");
        }
    }

    #[test]
    fn shoulders_bend_with_the_torso() {
        let m = body();
        let arm = m
            .positions
            .iter()
            .zip(&m.joints)
            .zip(&m.weights)
            .filter(|((p, j), _)| j[0] == RIGHT_ARM && p.y + MIDDLE.y > 1.7)
            .count();
        assert!(arm > 0);
        assert!(
            m.joints.iter().zip(&m.weights).any(|(j, w)| j[0] == RIGHT_ARM && j[1] == TORSO && w[1] > 0.3)
        );
    }
}
