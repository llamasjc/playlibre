//! The 3D view: picking, the move/scale/rotate gizmo, the selection box and grid.

use bevy::prelude::*;
use playlibre_engine::physics::orientation_quat;
use playlibre_engine::view::EngineState;
use playlibre_instance::{CFrame, InstanceId, InstanceTree, Property, PropertyValue, Rotation};
use playlibre_script::names;
use transform_gizmo_egui::mint;

use crate::{Editor, Tool};

fn to_bevy(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn from_bevy(v: Vec3) -> playlibre_instance::Vec3 {
    playlibre_instance::Vec3::new(v.x, v.y, v.z)
}

/// The nearest visible part under a ray, if any.
pub fn pick(tree: &InstanceTree, ray: Ray3d) -> Option<InstanceId> {
    let dir = ray.direction.as_vec3() * 10_000.0;
    playlibre_instance::geometry::raycast(tree, from_bevy(ray.origin), from_bevy(dir), |id| {
        tree.get_number(id, Property::Transparency).unwrap_or(0.0) < 1.0
            && tree.get_bool(id, Property::Locked) != Some(true)
    })
    .map(|hit| hit.part)
}

/// The parts inside something that isn't a part itself: a model, a folder
/// or a tool. Empty for parts, services and everything with no parts in it.
fn parts_inside(tree: &InstanceTree, id: InstanceId) -> Vec<InstanceId> {
    if !tree.class(id).is_ok_and(|c| c.is_user_creatable() && !c.is_physical() && !c.is_gui_object()) {
        return Vec::new();
    }
    let mut inside = tree.descendants(id).unwrap_or_default();
    inside.retain(|d| tree.class(*d).is_ok_and(|c| c.is_physical()));
    inside
}

/// The middle and size of the upright box around `parts`.
fn box_around(tree: &InstanceTree, parts: &[InstanceId]) -> Option<(Vec3, Vec3)> {
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for &part in parts {
        let Some((pos, turn)) = tree.pose(part) else { continue };
        let Some(size) = tree.get_vec3(part, Property::Size) else { continue };
        let turn = Mat3::from_quat(orientation_quat(turn));
        let half = to_bevy(size) / 2.0;
        let reach = turn.x_axis.abs() * half.x + turn.y_axis.abs() * half.y + turn.z_axis.abs() * half.z;
        low = low.min(to_bevy(pos) - reach);
        high = high.max(to_bevy(pos) + reach);
    }
    (low.is_finite() && high.is_finite()).then(|| ((low + high) / 2.0, high - low))
}

/// [`box_around`] everything in a model or folder, worked out again only
/// after the game changed (it is asked for every frame).
pub fn group_box(tree: &InstanceTree, id: InstanceId) -> Option<(Vec3, Vec3)> {
    type Kept = ((InstanceId, u64, usize, u64), Option<(Vec3, Vec3)>);
    thread_local! {
        static LAST: std::cell::RefCell<Option<Kept>> = const { std::cell::RefCell::new(None) };
    }
    let now = (id, tree.touched_epoch(), tree.touched_len(), tree.game_structure());
    LAST.with_borrow_mut(|last| {
        if let Some((at, found)) = last
            && *at == now
        {
            return *found;
        }
        let found = box_around(tree, &parts_inside(tree, id));
        *last = Some((now, found));
        found
    })
}

/// The point a model or folder is moved and turned by: its own pivot, its
/// primary part, or else the first part in it, as `GetPivot` has it.
fn group_pivot(tree: &InstanceTree, id: InstanceId) -> Option<playlibre_instance::Vec3> {
    let primary = tree
        .get_ref(id, Property::PrimaryPart)
        .filter(|p| tree.is_descendant_of(*p, id).unwrap_or(false))
        .and_then(|p| tree.get_vec3(p, Property::Position));
    let stored = || match tree.get_extra(id, names::PIVOT_POSITION) {
        Ok(Some(PropertyValue::Vec3(at))) => Some(at),
        _ => None,
    };
    let first = || tree.get_vec3(*parts_inside(tree, id).first()?, Property::Position);
    primary.or_else(stored).or_else(first)
}

/// Moves every part in a model or folder, and the pivots of the models in
/// it, by the same `motion`.
pub fn move_group(tree: &mut InstanceTree, id: InstanceId, motion: CFrame) {
    for part in parts_inside(tree, id) {
        let Some((pos, turn)) = tree.pose(part) else { continue };
        let to = motion * CFrame::new(pos, Rotation::from_orientation(turn));
        // A plain move leaves the turn exactly as it was.
        let turn = if motion.rot == Rotation::IDENTITY { turn } else { to.rot.to_orientation() };
        let _ = tree.set_pose(part, to.pos, turn);
    }
    let mut models = tree.descendants(id).unwrap_or_default();
    models.push(id);
    for model in models {
        let Ok(Some(PropertyValue::Vec3(pos))) = tree.get_extra(model, names::PIVOT_POSITION) else {
            continue;
        };
        let turn = match tree.get_extra(model, names::PIVOT_ORIENTATION) {
            Ok(Some(PropertyValue::Vec3(turn))) => turn,
            _ => Default::default(),
        };
        let to = motion * CFrame::new(pos, Rotation::from_orientation(turn));
        let _ = tree.set_extra(model, names::PIVOT_POSITION, Some(PropertyValue::Vec3(to.pos)));
        let turn = to.rot.to_orientation();
        let _ = tree.set_extra(model, names::PIVOT_ORIENTATION, Some(PropertyValue::Vec3(turn)));
    }
}

/// Turns everything in a model or folder about its pivot, by degrees as an
/// Orientation has them. False if there is nothing in it to turn.
pub fn turn_group(tree: &mut InstanceTree, id: InstanceId, degrees: playlibre_instance::Vec3) -> bool {
    let Some(pivot) = group_pivot(tree, id) else { return false };
    let to = CFrame::new(pivot, Rotation::from_orientation(degrees));
    move_group(tree, id, to * CFrame::new(pivot, Rotation::IDENTITY).inverse());
    true
}

fn row_matrix(m: Mat4) -> mint::RowMatrix4<f64> {
    let cols = m.to_cols_array_2d();
    let mut rows = [[0.0f64; 4]; 4];
    for (c, col) in cols.iter().enumerate() {
        for (r, value) in col.iter().enumerate() {
            rows[r][c] = *value as f64;
        }
    }
    rows.into()
}

fn v3(v: Vec3) -> mint::Vector3<f64> {
    mint::Vector3 { x: v.x as f64, y: v.y as f64, z: v.z as f64 }
}

fn from_v3(v: mint::Vector3<f64>) -> Vec3 {
    Vec3::new(v.x as f32, v.y as f32, v.z as f32)
}

/// Draws the gizmo for the selected part and applies any drag. Returns
/// whether the gizmo is under the pointer or being dragged.
pub fn gizmo(
    ui: &bevy_egui::egui::Ui,
    editor: &mut Editor,
    tree: &mut InstanceTree,
    camera: (&Camera, &GlobalTransform),
    viewport: bevy_egui::egui::Rect,
    now: f64,
    editing_allowed: bool,
) -> bool {
    use transform_gizmo_egui::{GizmoConfig, GizmoExt, GizmoMode, GizmoOrientation, GizmoResult};

    let Some(id) = editor.selection else { return false };
    if matches!(editor.tool, Tool::Select | Tool::Terrain) || !editing_allowed {
        return false;
    }
    let part = tree.get_vec3(id, Property::Position).zip(tree.get_vec3(id, Property::Size));
    // A model or folder moves and turns with everything in it.
    let group = part.is_none();
    let (pos, size) = match part {
        Some(part) => part,
        None if editor.tool == Tool::Scale || group_box(tree, id).is_none() => return false,
        None => match group_pivot(tree, id) {
            Some(pivot) => (pivot, playlibre_instance::Vec3::new(1.0, 1.0, 1.0)),
            None => return false,
        },
    };
    let orientation = if group { Some(Default::default()) } else { tree.get_vec3(id, Property::Orientation) };
    let rotation = orientation_quat(orientation.unwrap_or_default());
    let (cam, gt) = camera;
    let (modes, gizmo_orientation, snapping) = match editor.tool {
        Tool::Scale => (GizmoMode::all_scale(), GizmoOrientation::Local, editor.snap > 0.0),
        Tool::Rotate if orientation.is_some() => {
            (GizmoMode::all_rotate(), GizmoOrientation::Local, editor.angle_snap > 0.0)
        }
        Tool::Rotate => return false,
        _ => (GizmoMode::all_translate(), GizmoOrientation::Global, editor.snap > 0.0),
    };
    editor.gizmo.update_config(GizmoConfig {
        view_matrix: row_matrix(gt.to_matrix().inverse()),
        projection_matrix: row_matrix(cam.clip_from_view()),
        viewport,
        modes,
        orientation: gizmo_orientation,
        snapping,
        snap_distance: editor.snap.max(0.01),
        snap_scale: 0.25,
        snap_angle: editor.angle_snap.max(1.0).to_radians(),
        ..*editor.gizmo.config()
    });
    let target = transform_gizmo_egui::math::Transform {
        scale: v3(to_bevy(size)),
        rotation: mint::Quaternion {
            v: mint::Vector3 { x: rotation.x as f64, y: rotation.y as f64, z: rotation.z as f64 },
            s: rotation.w as f64,
        },
        translation: v3(to_bevy(pos)),
    };
    let result = editor.gizmo.interact(ui, &[target]);
    let active = editor.gizmo.is_focused() || result.is_some();
    if let Some((result, transforms)) = result
        && let Some(new) = transforms.first()
    {
        editor.history.begin_edit(tree, now);
        editor.dirty = true;
        match result {
            GizmoResult::Scale { .. } => {
                let size = from_bevy(from_v3(new.scale).max(Vec3::splat(0.05)));
                let _ = tree.set(id, Property::Size, PropertyValue::Vec3(size));
            }
            GizmoResult::Rotation { .. } | GizmoResult::Arcball { .. } => {
                let q = new.rotation;
                let quat = Quat::from_xyzw(q.v.x as f32, q.v.y as f32, q.v.z as f32, q.s as f32).normalize();
                if group {
                    turn_group(tree, id, degrees_from_quat(quat));
                    return active;
                }
                let _ = tree.set(id, Property::Orientation, PropertyValue::Vec3(degrees_from_quat(quat)));
            }
            _ => {
                let to = from_bevy(from_v3(new.translation));
                if group {
                    move_group(tree, id, CFrame::new(to - pos, Rotation::IDENTITY));
                    return active;
                }
                let pos = to;
                let _ = tree.set(id, Property::Position, PropertyValue::Vec3(pos));
            }
        }
    }
    active
}

/// The orientation (degrees around Y, then X, then Z) for a rotation,
/// rounded so repeated drags don't collect float noise.
pub fn degrees_from_quat(q: Quat) -> playlibre_instance::Vec3 {
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    let round = |r: f32| {
        let d = (r.to_degrees() * 100.0).round() / 100.0;
        if d == -0.0 { 0.0 } else { d }
    };
    playlibre_instance::Vec3::new(round(x), round(y), round(z))
}

/// Outlines the selected part, or the box around the selected model.
pub fn draw_selection(editor: NonSend<Editor>, engine: NonSend<EngineState>, mut gizmos: Gizmos) {
    let Some(id) = editor.selection else { return };
    let tree = engine.tree.borrow();
    if tree.is_destroyed(id).unwrap_or(true) {
        return;
    }
    let (Some(pos), Some(size)) = (tree.get_vec3(id, Property::Position), tree.get_vec3(id, Property::Size))
    else {
        if let Some((middle, size)) = group_box(&tree, id).filter(|_| !engine.is_playing()) {
            let around = Transform::from_translation(middle).with_scale(size + Vec3::splat(0.08));
            gizmos.cube(around, Color::srgb(1.0, 0.42, 0.17));
        }
        return;
    };
    let rotation = orientation_quat(tree.get_vec3(id, Property::Orientation).unwrap_or_default());
    let transform = Transform::from_translation(to_bevy(pos))
        .with_rotation(rotation)
        .with_scale(to_bevy(size) + Vec3::splat(0.08));
    gizmos.cube(transform, Color::srgb(1.0, 0.42, 0.17));
}

/// A faint grid at ground level while editing.
pub fn draw_grid(editor: NonSend<Editor>, engine: NonSend<EngineState>, mut gizmos: Gizmos) {
    if engine.is_playing() || !editor.show_grid {
        return;
    }
    let spacing = if editor.snap >= 1.0 { editor.snap * 4.0 } else { 4.0 };
    gizmos.grid(
        Isometry3d::new(Vec3::new(0.0, 0.02, 0.0), Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
        UVec2::splat(32),
        Vec2::splat(spacing),
        Color::srgba(1.0, 1.0, 1.0, 0.08),
    );
}

/// Moves the fly camera to look at the selection.
pub fn frame_selection(tree: &InstanceTree, id: InstanceId, transform: &mut Transform) {
    let part = tree.get_vec3(id, Property::Position).zip(tree.get_vec3(id, Property::Size));
    let Some((pos, size)) = part.map(|(p, s)| (to_bevy(p), to_bevy(s))).or_else(|| group_box(tree, id))
    else {
        return;
    };
    let radius = size.length().max(2.0);
    let back = transform.forward().as_vec3() * radius * 2.0;
    transform.translation = pos - back;
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::{ClassKind, PartShape};

    #[test]
    fn orientation_round_trips_through_quaternions() {
        for degrees in [[0.0, 45.0, 0.0], [30.0, 0.0, 0.0], [10.0, 20.0, 30.0], [0.0, 180.0, 0.0]] {
            let v = playlibre_instance::Vec3::new(degrees[0], degrees[1], degrees[2]);
            let back = degrees_from_quat(orientation_quat(v));
            let q1 = orientation_quat(v);
            let q2 = orientation_quat(back);
            assert!(q1.dot(q2).abs() > 0.9999, "{v:?} came back as {back:?}");
        }
    }

    #[test]
    fn a_model_moves_and_turns_as_one() {
        use playlibre_instance::Vec3 as V;
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "House").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        let part = |tree: &mut InstanceTree, x: f32| {
            let id = tree.create(ClassKind::Part, "Wall").unwrap();
            tree.set(id, Property::Position, PropertyValue::Vec3(V::new(x, 0.0, 0.0))).unwrap();
            tree.set(id, Property::Size, PropertyValue::Vec3(V::new(2.0, 2.0, 2.0))).unwrap();
            tree.set_parent(id, Some(model)).unwrap();
            id
        };
        let (a, b) = (part(&mut tree, 0.0), part(&mut tree, 10.0));
        assert_eq!(group_box(&tree, model), Some((Vec3::new(5.0, 0.0, 0.0), Vec3::new(12.0, 2.0, 2.0))));
        move_group(&mut tree, model, CFrame::new(V::new(0.0, 3.0, 0.0), Rotation::IDENTITY));
        assert_eq!(tree.get_vec3(b, Property::Position), Some(V::new(10.0, 3.0, 0.0)));
        assert_eq!(group_box(&tree, model).unwrap().0, Vec3::new(5.0, 3.0, 0.0), "worked out again");
        // It turns about its first part, which stays where it is.
        assert!(turn_group(&mut tree, model, V::new(0.0, 90.0, 0.0)));
        assert!(
            (to_bevy(tree.get_vec3(a, Property::Position).unwrap()) - Vec3::new(0.0, 3.0, 0.0)).length()
                < 1e-4
        );
        assert!(
            (to_bevy(tree.get_vec3(b, Property::Position).unwrap()) - Vec3::new(0.0, 3.0, -10.0)).length()
                < 1e-4
        );
        assert_eq!(group_box(&tree, ws), None, "services have no box");
        assert_eq!(group_box(&tree, a), None, "nor do parts, which have their own");
        assert!(!turn_group(&mut tree, a, V::new(0.0, 90.0, 0.0)));
    }

    #[test]
    fn picking_respects_rotation_and_balls() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let beam = tree.create(ClassKind::Part, "Beam").unwrap();
        tree.set_parent(beam, Some(ws)).unwrap();
        tree.set(beam, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(20.0, 1.0, 1.0)))
            .unwrap();
        tree.set(
            beam,
            Property::Orientation,
            PropertyValue::Vec3(playlibre_instance::Vec3::new(0.0, 90.0, 0.0)),
        )
        .unwrap();
        let down = |x: f32, z: f32| Ray3d::new(Vec3::new(x, 10.0, z), Dir3::NEG_Y);
        assert_eq!(pick(&tree, down(0.0, 8.0)), Some(beam), "the turned beam runs along Z");
        assert_eq!(pick(&tree, down(8.0, 0.0)), None);

        let ball = tree.create(ClassKind::Part, "Ball").unwrap();
        tree.set_parent(ball, Some(ws)).unwrap();
        tree.set(
            ball,
            Property::Position,
            PropertyValue::Vec3(playlibre_instance::Vec3::new(50.0, 0.0, 0.0)),
        )
        .unwrap();
        tree.set(ball, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(4.0, 4.0, 4.0)))
            .unwrap();
        let shape = PropertyValue::Enum(playlibre_instance::EnumValue::Shape(PartShape::Ball));
        tree.set(ball, Property::Shape, shape).unwrap();
        assert_eq!(pick(&tree, down(50.0, 0.0)), Some(ball));
        assert_eq!(pick(&tree, down(51.8, 1.8)), None, "the corner of the box is empty");
    }
}
