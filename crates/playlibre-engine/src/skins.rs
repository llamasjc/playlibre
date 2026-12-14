use std::collections::HashMap;
use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use playlibre_instance::skin::{self, Follow};
use playlibre_instance::{CFrame, InstanceId, Rotation};

use crate::view::{EngineState, PartAppearance, PartEntities, PartLink, PartMeshFile};

#[derive(Debug, Clone, PartialEq)]
pub struct SkinModel {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub bones: Vec<(String, CFrame)>,
    pub size: Vec3,
    pub tinted: bool,
}

fn pv(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn iv(v: Vec3) -> playlibre_instance::Vec3 {
    playlibre_instance::Vec3::new(v.x, v.y, v.z)
}

pub fn builtin(name: &str) -> Option<SkinModel> {
    let m = playlibre_avatar::smooth::mesh(name)?;
    Some(SkinModel {
        positions: m.positions.into_iter().map(pv).collect(),
        normals: m.normals.into_iter().map(pv).collect(),
        uvs: m.uvs,
        joints: m.joints,
        weights: m.weights,
        indices: m.indices,
        bones: m.bones.into_iter().map(|(n, at)| (n, CFrame::new(at, Rotation::IDENTITY))).collect(),
        size: pv(playlibre_avatar::smooth::SIZE),
        tinted: name.trim() == playlibre_avatar::smooth::BODY,
    })
}

pub fn parse_skinned(bytes: &[u8]) -> Option<SkinModel> {
    use rbx_mesh::mesh::{Bone4, Envelope4, Face2, Lod3, Mesh, Subset4, Vertex2};
    let mesh = rbx_mesh::read_mesh_versioned(std::io::Cursor::new(bytes)).ok()?;
    type Parts<'a> =
        (&'a [Vertex2], &'a [Envelope4], &'a [Face2], &'a [Lod3], &'a [Bone4], &'a [u8], &'a [Subset4]);
    let (vertices, envelopes, faces, lods, bones, names, subsets): Parts = match &mesh {
        Mesh::V4(m) => (&m.vertices, &m.envelopes, &m.faces, &m.lods, &m.bones, &m.bone_names, &m.subsets),
        Mesh::V5(m) => (&m.vertices, &m.envelopes, &m.faces, &m.lods, &m.bones, &m.bone_names, &m.subsets),
        _ => return None,
    };
    if bones.is_empty() || envelopes.len() != vertices.len() || vertices.is_empty() {
        return None;
    }
    let end = match lods {
        [_, next, ..] if (next.0 as usize) <= faces.len() && next.0 > 0 => next.0 as usize,
        _ => faces.len(),
    };
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for v in vertices {
        lo = lo.min(Vec3::from_array(v.pos));
        hi = hi.max(Vec3::from_array(v.pos));
    }
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let centre = (lo + hi) / 2.0;
    let name_at = |pos: u32| -> String {
        let rest = names.get(pos as usize..).unwrap_or_default();
        let len = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        String::from_utf8_lossy(&rest[..len]).into_owned()
    };
    let bones: Vec<(String, CFrame)> = bones
        .iter()
        .map(|b| {
            let c = &b.cframe;
            let rot = Rotation {
                x: playlibre_instance::Vec3::new(c.r00, c.r10, c.r20),
                y: playlibre_instance::Vec3::new(c.r01, c.r11, c.r21),
                z: playlibre_instance::Vec3::new(c.r02, c.r12, c.r22),
            };
            (name_at(b.bone_name_pos), CFrame::new(iv(Vec3::new(c.x, c.y, c.z) - centre), rot))
        })
        .collect();
    let mut joints = vec![[0u16; 4]; vertices.len()];
    let mut weights = vec![[0f32; 4]; vertices.len()];
    for s in subsets {
        let from = s.vertices_offset as usize;
        let to = (from + s.vertices_len as usize).min(vertices.len());
        for i in from..to {
            let e = &envelopes[i];
            let total: f32 = e.weights.iter().map(|w| f32::from(*w)).sum();
            for k in 0..4 {
                let id = s.bones.get(e.bones[k] as usize).and_then(|b| b.get());
                if let Some(id) = id.filter(|id| (*id as usize) < bones.len())
                    && total > 0.0
                {
                    joints[i][k] = id;
                    weights[i][k] = f32::from(e.weights[k]) / total;
                }
            }
        }
    }
    for w in &mut weights {
        if w.iter().sum::<f32>() <= 0.0 {
            *w = [1.0, 0.0, 0.0, 0.0];
        }
    }
    let mut indices = Vec::with_capacity(end * 3);
    for f in &faces[..end] {
        let ids = [f.0[0].0, f.0[1].0, f.0[2].0];
        if ids.iter().all(|&i| (i as usize) < vertices.len()) {
            indices.extend(ids);
        }
    }
    Some(SkinModel {
        positions: vertices.iter().map(|v| Vec3::from_array(v.pos) - centre).collect(),
        normals: vertices.iter().map(|v| Vec3::from_array(v.norm).normalize_or(Vec3::Y)).collect(),
        uvs: vertices.iter().map(|v| v.tex).collect(),
        joints,
        weights,
        indices,
        bones,
        size: hi - lo,
        tinted: false,
    })
}

pub fn load(name: &str) -> Option<SkinModel> {
    let name = name.trim();
    if let Some(m) = builtin(name) {
        return Some(m);
    }
    let name = name.strip_suffix(crate::view::NATURAL).unwrap_or(name);
    let lower = name.to_ascii_lowercase();
    let bytes = if crate::pictures::asset_id(name).is_some() {
        crate::pictures::bytes_for_kind(name, &["mesh"])?
    } else if lower.ends_with(".mesh") || lower.starts_with("rbxasset://") {
        crate::pictures::bytes_for(name)?
    } else {
        return None;
    };
    if !bytes.starts_with(b"version 4") && !bytes.starts_with(b"version 5") {
        return None;
    }
    parse_skinned(&bytes)
}

impl SkinModel {
    pub fn rest(&self, scale: Vec3) -> Vec<CFrame> {
        self.bones.iter().map(|(_, cf)| CFrame::new(iv(pv(cf.pos) * scale), cf.rot)).collect()
    }

    pub fn to_mesh(&self, scale: Vec3, lift: f32) -> Mesh {
        let positions: Vec<[f32; 3]> = self
            .positions
            .iter()
            .zip(&self.normals)
            .map(|(p, n)| (*p * scale + *n * lift).to_array())
            .collect();
        let normals: Vec<[f32; 3]> = self
            .normals
            .iter()
            .map(|n| (*n / scale.max(Vec3::splat(1e-4))).normalize_or(Vec3::Y).to_array())
            .collect();
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs.clone())
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(self.joints.clone()),
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, self.weights.clone())
            .with_inserted_indices(Indices::U32(self.indices.clone()));
        if self.tinted {
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; self.positions.len()]);
        }
        mesh
    }

    pub fn colors(&self, by_bone: &[[f32; 4]]) -> Vec<[f32; 4]> {
        self.joints
            .iter()
            .zip(&self.weights)
            .map(|(j, w)| {
                let mut c = [0f32; 4];
                for k in 0..4 {
                    let b = by_bone.get(j[k] as usize).copied().unwrap_or([1.0; 4]);
                    for (o, v) in c.iter_mut().zip(b) {
                        *o += v * w[k];
                    }
                }
                c
            })
            .collect()
    }
}

enum File {
    Loading(bevy::tasks::Task<Option<SkinModel>>),
    Ready(Option<Arc<SkinModel>>),
}

#[derive(Component)]
pub(crate) struct SkinJoint;

#[derive(Component)]
pub(crate) struct SkinDrawn;

struct View {
    part: InstanceId,
    file: String,
    model: Arc<SkinModel>,
    drawn: Entity,
    joints: Vec<Entity>,
    follows: Vec<Follow>,
    rest: Vec<CFrame>,
    scale: Vec3,
    lift: f32,
    mesh: Handle<Mesh>,
    tint: Vec<[f32; 4]>,
    clear: Option<(AssetId<StandardMaterial>, Handle<StandardMaterial>)>,
    bound: u64,
}

#[derive(Resource, Default)]
pub(crate) struct Skins {
    files: HashMap<String, File>,
    views: HashMap<Entity, View>,
    waiting: std::collections::HashSet<Entity>,
    frame: u64,
}

impl Skins {
    fn find(&mut self, name: &str) -> Option<Option<Arc<SkinModel>>> {
        match self.files.get(name) {
            Some(File::Ready(m)) => return Some(m.clone()),
            Some(File::Loading(_)) => return None,
            None => {}
        }
        if let Some(m) = builtin(name) {
            let m = Some(Arc::new(m));
            self.files.insert(name.to_owned(), File::Ready(m.clone()));
            return Some(m);
        }
        let owned = name.to_owned();
        let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        self.files.insert(name.to_owned(), File::Loading(pool.spawn(async move { load(&owned) })));
        None
    }

    fn poll(&mut self) -> bool {
        let mut arrived = false;
        for file in self.files.values_mut() {
            if let File::Loading(task) = file
                && task.is_finished()
            {
                let made = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
                *file = File::Ready(made.map(Arc::new));
                arrived = true;
            }
        }
        arrived
    }
}

fn cframe_of(t: &Transform) -> CFrame {
    let m = Mat3::from_quat(t.rotation);
    CFrame::new(iv(t.translation), Rotation { x: iv(m.x_axis), y: iv(m.y_axis), z: iv(m.z_axis) })
}

fn to_transform(cf: CFrame) -> Transform {
    let m = Mat3::from_cols(pv(cf.rot.x), pv(cf.rot.y), pv(cf.rot.z));
    Transform::from_translation(pv(cf.pos)).with_rotation(Quat::from_mat3(&m).normalize())
}

fn to_mat(cf: CFrame) -> Mat4 {
    to_transform(cf).to_matrix()
}

type PartQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static PartLink,
        &'static PartMeshFile,
        &'static PartAppearance,
        &'static Transform,
        &'static mut Visibility,
    ),
>;

type JointQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Transform, &'static mut GlobalTransform),
    (With<SkinJoint>, Without<PartLink>),
>;

type DrawnQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut MeshMaterial3d<StandardMaterial>, &'static mut Visibility),
    (With<SkinDrawn>, Without<PartLink>),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_skins(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut skins: ResMut<Skins>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut parts: PartQuery,
    changed: Query<Entity, (With<PartLink>, Changed<PartMeshFile>)>,
    part_materials: Query<(&MeshMaterial3d<StandardMaterial>, Option<&bevy::mesh::MeshTag>), With<PartLink>>,
    mut joints: JointQuery,
    mut drawn: DrawnQuery,
) {
    let skins = &mut *skins;
    skins.frame += 1;
    let arrived = skins.poll();
    let tree = engine.tree.borrow();
    let mut look: Vec<Entity> = changed.iter().collect();
    if arrived {
        look.extend(skins.waiting.drain());
    }
    let gone: Vec<Entity> = skins
        .views
        .iter()
        .filter(|(e, v)| parts.get(**e).map_or(true, |(_, f, ..)| f.0 != v.file))
        .map(|(e, _)| *e)
        .collect();
    for e in gone {
        if let Some(v) = skins.views.remove(&e) {
            commands.entity(v.drawn).despawn();
            for j in v.joints {
                commands.entity(j).despawn();
            }
            look.push(e);
        }
    }
    for entity in look {
        if skins.views.contains_key(&entity) {
            continue;
        }
        let Ok((link, file, _, transform, _)) = parts.get(entity) else { continue };
        if file.0.is_empty() {
            continue;
        }
        let model = match skins.find(&file.0) {
            None => {
                skins.waiting.insert(entity);
                continue;
            }
            Some(None) => continue,
            Some(Some(m)) => m,
        };
        if model.bones.is_empty() {
            continue;
        }
        let part = link.0;
        let builtin = playlibre_avatar::smooth::is_builtin(&file.0);
        let scale = if builtin { Vec3::ONE } else { transform.scale / model.size.max(Vec3::splat(1e-4)) };
        let lift = skin::layer_lift(&tree, part).unwrap_or(0.0);
        let rest = model.rest(scale);
        let mesh = meshes.add(model.to_mesh(scale, lift));
        let inverse = bindposes.add(SkinnedMeshInverseBindposes::from(
            rest.iter().map(|r| to_mat(*r).inverse()).collect::<Vec<_>>(),
        ));
        let joint_list: Vec<Entity> = rest
            .iter()
            .map(|_| commands.spawn((SkinJoint, Transform::IDENTITY, GlobalTransform::IDENTITY)).id())
            .collect();
        let material = part_materials.get(entity).map(|m| m.0.0.clone()).unwrap_or_default();
        let drawn = commands
            .spawn((
                SkinDrawn,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                SkinnedMesh { inverse_bindposes: inverse, joints: joint_list.clone() },
                Transform::IDENTITY,
                Visibility::Hidden,
                NoFrustumCulling,
            ))
            .id();
        let names: Vec<String> = model.bones.iter().map(|(n, _)| n.clone()).collect();
        let follows = skin::bind(&tree, part, &names);
        skins.views.insert(
            entity,
            View {
                part,
                file: file.0.clone(),
                model,
                drawn,
                joints: joint_list,
                follows,
                rest,
                scale,
                lift,
                mesh,
                tint: Vec::new(),
                clear: None,
                bound: tree.workspace_structure(),
            },
        );
    }

    let structure = tree.workspace_structure();
    let rebind = skins.frame.is_multiple_of(60);
    let mut hide: Vec<Entity> = Vec::new();
    for (entity, view) in skins.views.iter_mut() {
        if view.bound != structure || rebind {
            let names: Vec<String> = view.model.bones.iter().map(|(n, _)| n.clone()).collect();
            view.follows = skin::bind(&tree, view.part, &names);
            view.bound = structure;
            let lift = skin::layer_lift(&tree, view.part).unwrap_or(0.0);
            if lift != view.lift
                && let Some(mut m) = meshes.get_mut(&view.mesh)
            {
                view.lift = lift;
                let mut fresh = view.model.to_mesh(view.scale, lift);
                if let Some(old) = m.attribute(Mesh::ATTRIBUTE_COLOR).cloned() {
                    fresh.insert_attribute(Mesh::ATTRIBUTE_COLOR, old);
                }
                *m = fresh;
            }
        }
        let Ok((_, _, appearance, transform, _)) = parts.get(*entity) else { continue };
        let appearance = *appearance;
        let part_cf = cframe_of(transform);
        let part_at = |id: InstanceId| -> Option<CFrame> {
            let e = entities.0.get(&id)?;
            parts.get(*e).ok().map(|(_, _, _, t, _)| cframe_of(t))
        };
        let now = skin::pose(&tree, part_cf, &view.rest, &view.follows, &part_at);
        for (j, cf) in view.joints.iter().zip(&now) {
            if let Ok((mut t, mut g)) = joints.get_mut(*j) {
                let fresh = to_transform(*cf);
                *t = fresh;
                *g = GlobalTransform::from(fresh);
            }
        }
        let layered = view.lift > 0.0;
        let mut alpha_low = false;
        if view.model.tinted {
            let by_bone: Vec<[f32; 4]> = view
                .follows
                .iter()
                .map(|f| match f {
                    Follow::Part(p) => entities
                        .0
                        .get(p)
                        .and_then(|e| parts.get(*e).ok())
                        .map(|(_, _, a, _, _)| {
                            let c = a.color.to_linear();
                            [c.red, c.green, c.blue, 1.0 - a.transparency]
                        })
                        .unwrap_or([1.0; 4]),
                    _ => [1.0; 4],
                })
                .collect();
            alpha_low = by_bone.iter().any(|c| c[3] < 0.999);
            if by_bone != view.tint {
                if let Some(mut m) = meshes.get_mut(&view.mesh) {
                    m.insert_attribute(Mesh::ATTRIBUTE_COLOR, view.model.colors(&by_bone));
                }
                view.tint = by_bone;
            }
        }
        let all_clear = view.model.tinted && view.tint.iter().all(|c| c[3] <= 0.001);
        let shown = appearance.transparency < 0.999 && !all_clear;
        if !layered && shown {
            for f in &view.follows {
                if let Follow::Part(p) = f
                    && let Some(e) = entities.0.get(p)
                {
                    hide.push(*e);
                }
            }
        }
        hide.push(*entity);
        let (base, tag) =
            part_materials.get(*entity).map(|(m, t)| (m.0.clone(), t.cloned())).unwrap_or_default();
        let material = if alpha_low {
            match &view.clear {
                Some((id, h)) if *id == base.id() => h.clone(),
                _ => {
                    let mut m = materials.get(&base).cloned().unwrap_or_default();
                    m.alpha_mode = AlphaMode::Blend;
                    let h = materials.add(m);
                    view.clear = Some((base.id(), h.clone()));
                    h
                }
            }
        } else {
            base
        };
        if let Ok((mut m, mut v)) = drawn.get_mut(view.drawn) {
            if m.0 != material {
                m.0 = material;
            }
            let wanted = if shown { Visibility::Inherited } else { Visibility::Hidden };
            v.set_if_neq(wanted);
        }
        match tag {
            Some(tag) => commands.entity(view.drawn).insert(tag),
            None => commands.entity(view.drawn).remove::<bevy::mesh::MeshTag>(),
        };
        if !appearance.shadow {
            commands.entity(view.drawn).insert(bevy::light::NotShadowCaster);
        } else {
            commands.entity(view.drawn).remove::<bevy::light::NotShadowCaster>();
        }
    }
    for e in hide {
        if let Ok((_, _, _, _, mut v)) = parts.get_mut(e) {
            v.set_if_neq(Visibility::Hidden);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_bends_where_its_limbs_go() {
        let m = builtin(playlibre_avatar::smooth::BODY).unwrap();
        assert!(m.tinted);
        let rest = m.rest(Vec3::ONE);
        let mut now = rest.clone();
        let arm = m.bones.iter().position(|(n, _)| n == "Right Arm").unwrap();
        now[arm] = CFrame::new(rest[arm].pos + playlibre_instance::Vec3::new(0.0, 0.0, -3.0), rest[arm].rot);
        let moved = m
            .positions
            .iter()
            .zip(&m.joints)
            .zip(&m.weights)
            .filter(|((_, j), w)| j[0] as usize == arm && w[0] > 0.99)
            .map(|((p, j), w)| skin::skin_point(iv(*p), *j, *w, &rest, &now))
            .next()
            .unwrap();
        assert!(moved.z < -2.0);
        let colors = m.colors(&[[1.0, 0.0, 0.0, 1.0]; 6]);
        assert!(colors.iter().all(|c| (c[0] - 1.0).abs() < 1e-5));
    }

    #[test]
    fn layers_sit_outside_the_body() {
        let m = builtin(playlibre_avatar::smooth::SHIRT).unwrap();
        let mesh = m.to_mesh(Vec3::ONE, 0.1);
        let Some(VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            panic!()
        };
        assert!((Vec3::from_array(p[0]) - m.positions[0]).length() > 0.09);
        assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some());
    }
}
