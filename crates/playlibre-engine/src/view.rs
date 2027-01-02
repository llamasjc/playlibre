//! Bevy integration: mirroring parts onto entities, drawing them, cameras,
//! and turning keyboard input into character movement.

use std::collections::{HashMap, HashSet};

use crate::beat::Beat;
use crate::part_changes::{self, PartChanges};
use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::input::gamepad::{GamepadRumbleIntensity, GamepadRumbleRequest};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use playlibre_instance::lens::Lens;
use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, Material, NormalId, PartShape, Property, PropertyValue,
};
use playlibre_script::{MouseLock, SharedTree};

use crate::view_effects::Air;
use crate::{CharacterInput, LogEntry, PlaySession};

/// The world being shown, plus the play session when one is running.
///
/// Lua is single-threaded, so this is a non-send resource.
pub struct EngineState {
    pub tree: SharedTree,
    pub session: Option<PlaySession>,
    /// Every log line since the app started (the UI shows these).
    pub log: Vec<LogEntry>,
    /// Particle bursts waiting to be sent out by the renderer.
    pub emits: Vec<(InstanceId, u32)>,
    /// A joined game coming back after its connection dropped (see
    /// [`PlaySession::rejoin`]): stepped out of sight while `session` keeps
    /// showing the world as it was, then put in its place once it has
    /// arrived.
    pub rejoining: Option<PlaySession>,
}

impl EngineState {
    pub fn new(tree: InstanceTree) -> Self {
        Self {
            tree: std::rc::Rc::new(std::cell::RefCell::new(tree)),
            session: None,
            log: Vec::new(),
            emits: Vec::new(),
            rejoining: None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.session.is_some()
    }

    /// Hands the camera to the next game step.
    pub(crate) fn show_rig(&mut self, rig: CameraRig, aside: bool) {
        if let Some(session) = &mut self.session {
            let eye = session.eye.get_or_insert_default();
            (eye.rig, eye.aside) = (rig, aside);
        }
    }

    /// Once the game in [`rejoining`](Self::rejoining) has its world and
    /// the player in it, shows it instead of the session whose connection
    /// dropped. Returns whether it did.
    pub fn take_over_rejoin(&mut self) -> bool {
        if !self.rejoining.as_ref().is_some_and(PlaySession::arrived) {
            return false;
        }
        let Some(mut fresh) = self.rejoining.take() else { return false };
        if let Some(mut old) = self.session.take() {
            fresh.take_place_of(&old);
            old.stop();
            self.log.extend(old.take_log());
        }
        self.tree = fresh.runtime().tree().clone();
        self.session = Some(fresh);
        true
    }
}

/// Set by the host app when its own UI is using the mouse or keyboard, so
/// the 3D view doesn't react at the same time.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct InputCapture {
    pub pointer: bool,
    pub keyboard: bool,
}

/// This frame's character input, filled from the keyboard.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct PlayInput(pub CharacterInput);

/// Links an entity to the part it mirrors.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartLink(pub InstanceId);

/// The part's name, for debugging and lookups.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct PartName(pub String);

/// How the part should look. The renderer turns this into a material.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct PartAppearance {
    pub color: Color,
    pub transparency: f32,
    pub material: Material,
    /// How many times surface textures repeat across the part, or 0 for
    /// once every [`TEXTURE_STUDS`] on each side.
    pub texture_repeat: f32,
    /// How mirror-like it is, from 0 to 1.
    pub reflectance: f32,
    /// Whether it casts a shadow.
    pub shadow: bool,
}

/// Which mesh the part is drawn with.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartGeometry(pub PartShape);

/// The model file a part is drawn with instead of its shape (empty for none).
#[derive(Component, Debug, Clone, PartialEq, Eq, Default)]
pub struct PartMeshFile(pub String);

/// The picture wrapped over a part's model (empty for none).
#[derive(Component, Debug, Clone, PartialEq, Eq, Default)]
pub struct PartMeshTexture(pub String);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartAnchored;

/// The pictures a part's surface is drawn with instead of its material's
/// look: from a surface appearance inside it or the material variant it
/// uses (see [`playlibre_instance::surface`]). None for most parts.
#[derive(Component, Debug, Clone, PartialEq, Default)]
pub struct PartSurface(pub Option<std::sync::Arc<playlibre_instance::surface::SurfaceLook>>);

/// The transform that draws a part of `shape` and `size` at `pos` with `orientation`.
///
/// Meshes are unit-sized; balls use their smallest side and cylinders (which
/// lie along X) use the smaller of their other two sides as the diameter.
pub fn part_transform(
    pos: playlibre_instance::Vec3,
    size: playlibre_instance::Vec3,
    orientation: playlibre_instance::Vec3,
    shape: PartShape,
) -> Transform {
    let size = to_bevy(size).max(Vec3::splat(0.01));
    let scale = match shape {
        PartShape::Ball => Vec3::splat(size.min_element()),
        PartShape::Cylinder => {
            let d = size.y.min(size.z);
            Vec3::new(size.x, d, d)
        }
        PartShape::Block | PartShape::Wedge => size,
    };
    Transform::from_translation(to_bevy(pos))
        .with_rotation(crate::physics::orientation_quat(orientation))
        .with_scale(scale)
}

/// The `Scale` a classic head mesh is given in a standard body (the one a
/// player's head is drawn at).
const HEAD_MESH_SCALE: f32 = 1.25;

/// The size `part` is drawn at. A part holding a head mesh (a `SpecialMesh`
/// whose MeshType is Head: the head of a character a game builds itself,
/// whose part is 2 by 1 by 1) is drawn as big as a player character's head,
/// times the mesh's Scale over the standard one, whatever the part's size.
pub fn drawn_size(
    tree: &InstanceTree,
    part: InstanceId,
    size: playlibre_instance::Vec3,
) -> playlibre_instance::Vec3 {
    use playlibre_script::names::{MESH_SCALE, MESH_TYPE};
    let Ok(children) = tree.children(part) else { return size };
    for &child in children {
        if tree.class(child) != Ok(ClassKind::SpecialMesh) {
            continue;
        }
        if tree.extra_text(child, MESH_TYPE) != Some("Head") {
            continue;
        }
        let scale = match tree.get_extra(child, MESH_SCALE) {
            Ok(Some(PropertyValue::Vec3(s))) => s,
            _ => playlibre_instance::Vec3::new(HEAD_MESH_SCALE, HEAD_MESH_SCALE, HEAD_MESH_SCALE),
        };
        let head = playlibre_avatar::HEAD_SIZE;
        return playlibre_instance::Vec3::new(
            head.x * scale.x / HEAD_MESH_SCALE,
            head.y * scale.y / HEAD_MESH_SCALE,
            head.z * scale.z / HEAD_MESH_SCALE,
        );
    }
    size
}

/// How a `SpecialMesh` (or an older `BlockMesh` or `CylinderMesh`) in a
/// part draws it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MeshLook {
    pub kind: &'static str,
    pub scale: Vec3,
    pub offset: Vec3,
    pub file: String,
    pub texture: String,
}

const MESH_KINDS: [&str; 12] = [
    "Head",
    "Torso",
    "Wedge",
    "Sphere",
    "Cylinder",
    "FileMesh",
    "Brick",
    "Prism",
    "Pyramid",
    "ParallelRamp",
    "RightAngleRamp",
    "CornerWedge",
];

pub(crate) fn mesh_look(tree: &InstanceTree, part: InstanceId) -> Option<MeshLook> {
    use playlibre_script::names::{MESH_SCALE, MESH_TYPE, STAND_IN};
    let children = tree.children(part).ok()?;
    let child = children.iter().copied().find(|c| match tree.class(*c) {
        Ok(ClassKind::SpecialMesh) => true,
        Ok(ClassKind::Other) => {
            matches!(tree.get_str(*c, Property::OtherClass), Some("BlockMesh" | "CylinderMesh"))
        }
        _ => false,
    })?;
    let extra = |name: &str| tree.get_extra(child, name).ok().flatten();
    let class = match extra(STAND_IN) {
        Some(PropertyValue::String(c)) => c,
        _ => tree.get_string(child, Property::OtherClass).unwrap_or_default(),
    };
    let kind = match (class.as_str(), extra(MESH_TYPE)) {
        ("BlockMesh", _) => "Brick",
        ("CylinderMesh", _) => "CylinderMesh",
        (_, Some(PropertyValue::String(k))) => MESH_KINDS.iter().copied().find(|n| *n == k).unwrap_or("Head"),
        (_, Some(PropertyValue::Number(n))) => MESH_KINDS.get(n as usize).copied().unwrap_or("Head"),
        _ => "Head",
    };
    let vec = |names: &[&str], default: Vec3| {
        names
            .iter()
            .find_map(|n| match extra(n) {
                Some(PropertyValue::Vec3(v)) => Some(to_bevy(v)),
                _ => None,
            })
            .unwrap_or(default)
    };
    let text = |name: &str| match extra(name) {
        Some(PropertyValue::String(s)) => s.trim().to_owned(),
        _ => String::new(),
    };
    Some(MeshLook {
        kind,
        scale: vec(&[MESH_SCALE, "Scale"], Vec3::ONE),
        offset: vec(&["Offset"], Vec3::ZERO),
        file: text("MeshId"),
        texture: text("TextureId"),
    })
}

pub(crate) use crate::mesh_files::NATURAL;

/// While playing, a part is drawn out to this many times its biggest side
/// (and at least `DETAIL_MIN` studs away).
const DETAIL_PER_STUD: f32 = 120.0;
const DETAIL_MIN: f32 = 300.0;
const DETAIL_FLOOR: f32 = 600.0;

/// How many parts are brought into view in one frame, nearest first.
const SPAWN_BUDGET: usize = 1500;
/// Sixtieths of a second the rolling look takes to go through the whole workspace.
const ROLL_BEATS: usize = 30;
/// Sixtieths of a second the slower look takes, which checks each part against the tree.
const CHECK_BEATS: usize = 600;
/// How far the camera moves in a frame, in studs, to count as a jump.
const JUMP: f32 = 64.0;
const MOVING_FRAMES: u64 = 60;

/// Nanoseconds spent copying parts into the 3D view, for the speed report:
/// copying what changed, merging still parts, finding hidden ones, and giving
/// parts their mesh, material and pictures.
static SYNC_NANOS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// How many parts are in the 3D view, how many of them are drawn merged
/// into clusters, and how many clusters there are.
pub fn cluster_counts() -> (usize, usize, usize) {
    crate::clusters::counts()
}

/// Clusters formed and broken up since the last call.
pub fn cluster_churn() -> (usize, usize) {
    crate::clusters::take_churn()
}

/// Seconds spent copying parts into the 3D view since the last call.
pub fn take_sync_seconds() -> f64 {
    copy_seconds(take_sync_split())
}

/// The pieces of [`take_sync_split`] that count as copying parts into the
/// 3D view.
pub fn copy_seconds([copied, merged, hidden, _dressed]: [f64; 4]) -> f64 {
    copied + merged + hidden
}

/// Seconds spent bringing the parts in the 3D view up to date since the last
/// call: copying what changed, merging still parts, finding the ones hidden
/// behind others, and giving parts their mesh, material and pictures.
pub fn take_sync_split() -> [f64; 4] {
    SYNC_NANOS.each_ref().map(|n| n.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1e9)
}

/// Times one of the pieces of [`take_sync_split`] until it is dropped.
pub(crate) struct TimedSync(usize, web_time::Instant);

impl TimedSync {
    pub(crate) fn copying() -> Self {
        Self(0, web_time::Instant::now())
    }

    pub(crate) fn merging() -> Self {
        Self(1, web_time::Instant::now())
    }

    pub(crate) fn hiding() -> Self {
        Self(2, web_time::Instant::now())
    }

    pub(crate) fn dressing() -> Self {
        Self(3, web_time::Instant::now())
    }
}

impl Drop for TimedSync {
    fn drop(&mut self) {
        let took = self.1.elapsed().as_nanos() as u64;
        SYNC_NANOS[self.0].fetch_add(took, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What `sync_parts` remembers between frames, to skip the parts that
/// haven't changed.
#[derive(Default)]
struct PartSync {
    /// The tree it last looked at (a new one is looked over in full).
    tree: usize,
    /// Where it last read the tree's touched log, and that log's epoch.
    read: usize,
    epoch: u64,
    /// Where the camera was then.
    eye: Option<Vec3>,
    /// Whether parts in range were left to spawn next frame.
    pending: bool,
    /// Those parts, farthest first, so each frame takes the nearest off
    /// the end without looking over the workspace again.
    backlog: Vec<InstanceId>,
    /// Every part of the workspace, and where it is.
    spots: Spots,
    frames: u64,
    /// Where it last read the tree's log of what came, went or was resized,
    /// and that log's epoch.
    arranged_read: usize,
    arranged_epoch: u64,
    /// The game's material variants, gathered again when they change.
    variants: playlibre_instance::surface::Variants,
    /// Each surface appearance a drawn part uses, to the part, and back.
    appearance_part: FastMap<InstanceId, InstanceId>,
    part_appearance: FastMap<InstanceId, InstanceId>,
    work: Vec<InstanceId>,
    once: FastSet<InstanceId>,
    /// How far through the workspace's parts the rolling look and the
    /// slower one got.
    roll_at: usize,
    check_at: usize,
    /// Whether that found parts the logs had left out.
    miscounted: bool,
}

/// Where a part is and how big, as last read from the tree.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    centre: Vec3,
    /// Half the part's diagonal, and its longest side.
    half: f32,
    side: f32,
    /// Whether it has an entity.
    shown: bool,
}

/// The workspace's parts side by side, so finding the ones that came in or
/// went out of the camera's range doesn't read each from the tree.
#[derive(Default)]
struct Spots {
    ids: Vec<InstanceId>,
    spots: Vec<Spot>,
    at: FastMap<InstanceId, u32>,
}

impl Spots {
    fn read(tree: &InstanceTree, id: InstanceId) -> Option<(Vec3, f32, f32)> {
        let pos = tree.get_vec3(id, Property::Position)?;
        let size = tree.get_vec3(id, Property::Size)?;
        Some((to_bevy(pos), size.length() * 0.5, size.x.max(size.y).max(size.z)))
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.spots.clear();
        self.at.clear();
    }

    fn get(&self, id: InstanceId) -> Option<Spot> {
        self.at.get(&id).map(|at| self.spots[*at as usize])
    }

    /// Puts a part in, or brings where it is up to date.
    fn put(&mut self, tree: &InstanceTree, id: InstanceId) -> Option<Spot> {
        let (centre, half, side) = Self::read(tree, id)?;
        if let Some(at) = self.at.get(&id) {
            let spot = &mut self.spots[*at as usize];
            *spot = Spot { centre, half, side, shown: spot.shown };
            return Some(*spot);
        }
        let spot = Spot { centre, half, side, shown: false };
        self.at.insert(id, self.ids.len() as u32);
        self.ids.push(id);
        self.spots.push(spot);
        Some(spot)
    }

    /// Notes where a part that only moved is now. `at` is where it was in
    /// the table when last looked up. False for a part not in it.
    fn moved(&mut self, id: InstanceId, at: &mut u32, centre: Vec3) -> bool {
        if self.ids.get(*at as usize) != Some(&id) {
            let Some(now) = self.at.get(&id) else { return false };
            *at = *now;
        }
        self.spots[*at as usize].centre = centre;
        true
    }

    fn show(&mut self, id: InstanceId, shown: bool) {
        if let Some(at) = self.at.get(&id) {
            self.spots[*at as usize].shown = shown;
        }
    }

    fn remove(&mut self, id: InstanceId) {
        let Some(at) = self.at.remove(&id) else { return };
        self.ids.swap_remove(at as usize);
        self.spots.swap_remove(at as usize);
        if let Some(last) = self.ids.get(at as usize) {
            self.at.insert(*last, at);
        }
    }
}

/// How far from the camera parts are drawn.
#[derive(Clone, Copy)]
struct Range {
    eye: Option<Vec3>,
    radius: f32,
    /// How much farther small parts are drawn than usual, where they stop
    /// being drawn sooner than big ones (while playing).
    small: Option<f32>,
}

impl Range {
    /// How far a part is past where it stops being drawn (1 = right there).
    fn reach(&self, spot: &Spot) -> f32 {
        let Some(eye) = self.eye else { return 0.0 };
        let away = (spot.centre.distance(eye) - spot.half).max(0.0);
        let limit = match self.small {
            Some(small) => self
                .radius
                .min((spot.side * DETAIL_PER_STUD).max(DETAIL_MIN.min(spot.side * DETAIL_FLOOR)) * small),
            None => self.radius,
        };
        away / limit
    }
}

/// Whether `id` is a mesh object that changes how the part it is in is
/// drawn (see [`mesh_look`]).
fn is_part_mesh(tree: &InstanceTree, id: InstanceId) -> bool {
    match tree.class(id) {
        Ok(ClassKind::SpecialMesh) => true,
        Ok(ClassKind::Other) => {
            matches!(tree.get_str(id, Property::OtherClass), Some("BlockMesh" | "CylinderMesh"))
        }
        _ => false,
    }
}

impl PartSync {
    /// Parts whose surface may have changed though they didn't: a surface
    /// appearance put in, changed or taken out, or a material variant (or
    /// the material service) changed, which may change any part. Reads the
    /// logs from where the view last read them.
    fn surface_changes(&mut self, tree: &InstanceTree, tree_ptr: usize, out: &mut Vec<InstanceId>) -> bool {
        use playlibre_instance::surface::{MATERIAL_VARIANT, SURFACE_APPEARANCE, is_kept_class};
        let (epoch, touched) = tree.touched_since(self.read);
        let (arranged_epoch, arranged) = tree.arranged_since(self.arranged_read);
        if self.tree != tree_ptr || epoch != self.epoch || arranged_epoch != self.arranged_epoch {
            return true;
        }
        let service = tree.service(playlibre_instance::ClassKind::MaterialService);
        let mut all = false;
        for &id in touched.iter().chain(arranged) {
            if let Some(part) = self.appearance_part.get(&id) {
                out.push(*part);
            }
            let Ok(class) = tree.class(id) else {
                all |= self.variants.ids().any(|v| v == id);
                continue;
            };
            if class.is_a(ClassKind::Part) {
                continue;
            }
            if is_kept_class(tree, id, SURFACE_APPEARANCE) {
                if let Ok(Some(parent)) = tree.parent(id) {
                    out.push(parent);
                }
                continue;
            }
            if !all
                && (Some(id) == service
                    || is_kept_class(tree, id, MATERIAL_VARIANT)
                    || service.is_some_and(|s| tree.is_descendant_of(id, s).unwrap_or(false))
                    || self.variants.ids().any(|v| v == id))
            {
                all = true;
            }
        }
        // A folder of variants moved out of the service.
        if !all && !arranged.is_empty() && !self.variants.is_empty() {
            all = self
                .variants
                .ids()
                .any(|v| !service.is_some_and(|s| tree.is_descendant_of(v, s).unwrap_or(false)));
        }
        all
    }

    /// Notes which surface appearance (if any) a part now draws with.
    fn note_surface(&mut self, part: InstanceId, surface: &PartSurface) {
        if let Some(old) = self.part_appearance.remove(&part) {
            self.appearance_part.remove(&old);
        }
        if let Some(look) = surface.0.as_ref().filter(|l| !l.from_variant) {
            self.part_appearance.insert(part, look.source);
            self.appearance_part.insert(look.source, part);
        }
    }
}

/// Each part's entity, and the part as it last showed it.
#[derive(Resource, Default)]
pub(crate) struct PartEntities(pub(crate) FastMap<InstanceId, Entity>, FastMap<InstanceId, Shown>);

/// The revisions of a part an entity last showed.
#[derive(Clone, Copy)]
struct Shown {
    revision: u64,
    /// The tree's `still_revision`: while it stays the same, the part has
    /// only moved. None for a part to be copied in full whatever changed,
    /// such as one drawn with a mesh object.
    still: Option<u64>,
    entity: Entity,
    /// Where it was in [`Spots`] when last looked up.
    at: u32,
    /// The last frame it changed in.
    changed: Option<u64>,
    /// The orientation it was last turned to, and the same as a rotation.
    /// (Most of what moves every frame doesn't turn.)
    turn: (playlibre_instance::Vec3, Quat),
}

impl Shown {
    fn rotation(&mut self, orientation: playlibre_instance::Vec3) -> Quat {
        if self.turn.0 != orientation {
            self.turn = (orientation, crate::physics::orientation_quat(orientation));
        }
        self.turn.1
    }
}

/// Hash maps with a fast hash, for ones looked up thousands of times a frame.
type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;
type FastSet<K> = bevy::platform::collections::HashSet<K>;

/// Mirrors the tree into the ECS and runs the play session each frame.
/// Works headless; add [`RenderPlugin`] to draw.
pub struct EnginePlugin;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum EngineSet {
    /// Reading input into [`PlayInput`].
    Input,
    /// Stepping scripts and physics.
    Simulate,
    /// Copying the tree into entities.
    Sync,
}

impl Plugin for EnginePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PartEntities>()
            .init_resource::<StepTime>()
            .init_resource::<PlayInput>()
            .init_resource::<InputCapture>()
            .init_resource::<crate::between::Motion>()
            .init_resource::<crate::between::Stepped>()
            .init_resource::<crate::along::Along>()
            .configure_sets(Update, (EngineSet::Input, EngineSet::Simulate, EngineSet::Sync).chain())
            .init_resource::<crate::beat::Beat>()
            .add_systems(PreUpdate, crate::beat::count_frame)
            .init_schedule(Upkeep)
            .add_systems(First, run_upkeep.after(bevy::time::TimeSystems))
            .add_systems(Update, step_session.in_set(EngineSet::Simulate))
            .add_systems(
                Update,
                (
                    crate::along::put_back,
                    sync_parts,
                    blend_moving,
                    crate::along::go_along,
                    crate::between::start_glides,
                )
                    .chain()
                    .in_set(EngineSet::Sync),
            );
    }
}

/// What has to be looked after now and then but not in every frame: it runs 60 times a second at
/// most, at the start of a frame.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Upkeep;

fn run_upkeep(world: &mut World) {
    if world.resource::<crate::beat::Beat>().due() {
        world.run_schedule(Upkeep);
    }
}

/// The parts of each character's body, for the tree and structure in `made`.
#[derive(Default)]
struct Bodies {
    made: Option<(usize, u64)>,
    parts: FastMap<InstanceId, Vec<InstanceId>>,
}

/// Physics runs in fixed ticks, so a frame often falls between two of them:
/// what the last tick moved is drawn that much of the way from where it was
/// to where it is, and motion looks smooth at any frame rate. (Parts welded
/// to it, and a character's whole body, go along with it.)
#[allow(clippy::too_many_arguments)]
fn blend_moving(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut parts: Query<&mut Transform, crate::clusters::Parts>,
    mut blended: Local<FastSet<InstanceId>>,
    mut now: Local<FastSet<InstanceId>>,
    mut members: Local<FastMap<InstanceId, Vec<InstanceId>>>,
    mut group: Local<Vec<InstanceId>>,
    mut bodies: Local<Bodies>,
    mut motion: ResMut<crate::between::Motion>,
) {
    let _timed = TimedSync::copying();
    let tree = engine.tree.borrow();
    now.clear();
    // (A body's parts are often turned the same way.)
    let mut last = (playlibre_instance::Vec3::ZERO, Quat::IDENTITY);
    let mut pose = |id: InstanceId| {
        let pos = tree.get_vec3(id, Property::Position)?;
        let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
        if orientation != last.0 {
            last = (orientation, crate::physics::orientation_quat(orientation));
        }
        Some((to_bevy(pos), last.1))
    };
    let made = Some((std::ptr::from_ref(&*tree) as usize, tree.workspace_structure()));
    if bodies.made != made {
        bodies.made = made;
        bodies.parts.clear();
    }
    if let Some(physics) = engine.session.as_ref().filter(|_| !motion.aside).map(|s| s.shown().physics()) {
        let a = physics.blend_amount();
        motion.behind = a * crate::physics::TICK;
        members.retain(|_, parts| {
            let used = !parts.is_empty();
            parts.clear();
            used
        });
        for (member, root) in physics.welded_to() {
            members.entry(root).or_default().push(member);
        }
        let session = engine.session.as_ref().map(|s| s.shown());
        let steered = session.and_then(|s| s.character()).map(|c| c.root);
        if let Some((s, root)) = session.zip(steered) {
            members.entry(root).or_default().extend(&s.welds.along);
        }
        for (id, at, blend) in physics.drawn_between() {
            // Moved since by something else (a script): drawn where it is.
            if tree.get_vec3(id, Property::Position) != Some(at) {
                continue;
            }
            let after = to_bevy(at);
            let (shown, turn) = blend.at(a);
            let shown = to_bevy(shown);
            group.clear();
            group.push(id);
            group.extend(members.get(&id).into_iter().flatten().copied());
            if tree.name(id) == Ok(playlibre_script::names::character::ROOT_PART)
                && let Some(model) = tree.parent(id).ok().flatten()
            {
                let body = bodies
                    .parts
                    .entry(model)
                    .or_insert_with(|| tree.descendants_of_class(model, ClassKind::Part));
                group.extend(body.iter().copied().filter(|p| *p != id));
            }
            for &part in group.iter() {
                if !now.insert(part) {
                    continue;
                }
                let (Some(entity), Some((pos, rotation))) = (entities.0.get(&part), pose(part)) else {
                    continue;
                };
                let Ok(mut t) = parts.get_mut(*entity) else { continue };
                motion.riders.push(crate::between::Rider {
                    id: part,
                    entity: *entity,
                    blend,
                    offset: pos - after,
                    rotation,
                    placed: pos,
                    turns: true,
                });
                let translation = shown + turn * (pos - after);
                let rotation = turn * rotation;
                if t.translation != translation || t.rotation != rotation {
                    t.translation = translation;
                    t.rotation = rotation;
                }
            }
        }
    }
    // What was drawn between ticks last frame and isn't now goes back to
    // where it really is.
    for part in blended.iter().filter(|p| !now.contains(*p)) {
        let (Some(entity), Some((pos, rotation))) = (entities.0.get(part), pose(*part)) else { continue };
        if let Ok(mut t) = parts.get_mut(*entity) {
            motion.note_move(*entity, *t);
            t.translation = pos;
            t.rotation = rotation;
        }
    }
    std::mem::swap(&mut *blended, &mut *now);
}

/// How long the last frame's game step (scripts and physics) took, in seconds.
#[derive(Resource, Default)]
pub struct StepTime(pub f32);

fn step_session(
    mut engine: NonSendMut<EngineState>,
    time: Res<Time>,
    input: Res<PlayInput>,
    mut took: ResMut<StepTime>,
    mut stepped: ResMut<crate::between::Stepped>,
    quality: Option<Res<GraphicsQuality>>,
    cameras: Query<&GlobalTransform, With<CameraRig>>,
) {
    let engine = &mut *engine;
    let aside = stepped.took.take();
    let Some(session) = engine.session.as_mut() else {
        took.0 = aside.unwrap_or(0.0);
        return;
    };
    if let Some(q) = &quality {
        session.set_graphics_level((!q.auto).then_some(q.level));
        let eye = cameras.iter().next().filter(|_| q.lean()).map(|t| {
            let (at, ahead) = (t.translation(), t.forward());
            crate::thin::Eye::new(
                playlibre_instance::Vec3::new(at.x, at.y, at.z),
                playlibre_instance::Vec3::new(ahead.x, ahead.y, ahead.z),
            )
        });
        session.set_thin(eye);
        session.set_view_reach(q.view_distance());
    }
    if let Some(aside) = aside {
        took.0 = aside;
        return;
    }
    // Clamp long frames (a window drag, a breakpoint) so physics stays sane.
    let dt = stepped.dt.take().unwrap_or(time.delta_secs()).min(0.1);
    took.0 = step_engine(engine, dt, input.0);
}

/// Steps the game being played by `dt` seconds. Returns how long it took.
pub(crate) fn step_engine(engine: &mut EngineState, dt: f32, input: CharacterInput) -> f32 {
    let Some(session) = engine.session.as_mut() else { return 0.0 };
    let began = web_time::Instant::now();
    let stepped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.step(dt, input)));
    let took = began.elapsed().as_secs_f32();
    if let Err(why) = stepped {
        let why = why
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| why.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let mut log = session.take_log();
        log.push(crate::session::LogEntry {
            level: crate::session::LogLevel::Error,
            time: 0.0,
            text: format!("The game stopped after an error: {why}"),
        });
        engine.log.extend(log);
        engine.session = None;
        return took;
    }
    engine.log.extend(session.take_log());
    engine.emits.extend(session.take_emits());
    let shown = session.shown_tree();
    if !std::rc::Rc::ptr_eq(&engine.tree, &shown) {
        engine.tree = shown;
    }
    if let Some(fresh) = engine.rejoining.as_mut() {
        // Out of sight, and with nobody steering it yet.
        let stepped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fresh.step(dt, CharacterInput::default())
        }));
        if stepped.is_err() {
            engine.rejoining = None;
        } else {
            engine.log.extend(fresh.take_log());
            fresh.take_emits();
        }
    }
    engine.take_over_rejoin();
    took
}

pub(crate) fn to_bevy(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

/// What [`sync_parts`] keeps up to date on each part's entity.
type PartPieces = (
    &'static mut Transform,
    &'static mut PartAppearance,
    &'static mut PartName,
    &'static mut PartGeometry,
    &'static mut PartMeshFile,
    &'static mut PartMeshTexture,
    &'static mut PartSurface,
    Has<PartAnchored>,
    Entity,
);

/// What new parts are dressed with, where they are drawn at all.
#[derive(bevy::ecs::system::SystemParam)]
struct Dress<'w> {
    changes: Option<ResMut<'w, PartChanges>>,
    meshes: Option<Res<'w, PartMeshes>>,
    textures: Option<Res<'w, MaterialTextures>>,
    materials: Option<ResMut<'w, Assets<StandardMaterial>>>,
    shared: Option<ResMut<'w, SharedMaterials>>,
}

impl Dress<'_> {
    /// The mesh, material and visibility a part starts with.
    fn first_look(
        &mut self,
        appearance: &PartAppearance,
        shape: PartShape,
    ) -> Option<(Mesh3d, MeshMaterial3d<StandardMaterial>, Visibility)> {
        let material =
            self.shared.as_mut()?.get(appearance, self.textures.as_ref()?, self.materials.as_mut()?);
        Some((Mesh3d(self.meshes.as_ref()?.get(shape)), MeshMaterial3d(material), visibility_for(appearance)))
    }

    fn note(&mut self, part: Entity, what: u16) {
        if what != 0
            && let Some(changes) = &mut self.changes
        {
            changes.note(part, what);
        }
    }
}

/// The camera, for how far away parts are.
type ViewCamera = (&'static GlobalTransform, &'static Projection);
pub(crate) type MainCamera = (With<Camera3d>, Without<PartLink>, Without<crate::rehearse::Understudy>);

fn put_at(
    entity: Entity,
    mut transform: Mut<Transform>,
    pos: playlibre_instance::Vec3,
    rotation: Quat,
    motion: &mut crate::between::Motion,
) {
    let fresh = Transform { translation: to_bevy(pos), rotation, scale: transform.scale };
    if *transform != fresh {
        motion.note_move(entity, *transform);
        *transform = fresh;
    }
}

type PartsWhole<'w, 's> = Query<'w, 's, PartPieces, crate::clusters::Parts>;
type PartsPlaced<'w, 's> = Query<'w, 's, &'static mut Transform, crate::clusters::Parts>;

/// Mirrors workspace parts onto entities, reading only the ones that
/// changed, came or went, as the tree's logs tell.
#[allow(clippy::too_many_arguments)]
fn sync_parts(
    engine: NonSend<EngineState>,
    mut entities: ResMut<PartEntities>,
    mut commands: Commands,
    mut parts: ParamSet<(PartsWhole, PartsPlaced)>,
    cameras: Query<ViewCamera, MainCamera>,
    mut sync: Local<PartSync>,
    quality: Option<Res<GraphicsQuality>>,
    mut dress: Dress,
    mut motion: ResMut<crate::between::Motion>,
    beat: Res<Beat>,
    frame: Res<bevy::diagnostic::FrameCount>,
) {
    let _timed = TimedSync::copying();
    let mut tree = engine.tree.borrow_mut();
    // While playing, the session reads the change journal (for Changed events).
    if !engine.is_playing() {
        tree.clear_changes();
    }
    // Nothing of the 3D view shows behind a loading screen: keep up only now
    // and then (so the world is there when it goes), leaving the frames to
    // the loading itself.
    let loading = LOADING_SCREEN.load(std::sync::atomic::Ordering::Relaxed);
    let arriving = engine.session.as_ref().is_some_and(|s| s.shown().joining().is_some());
    if engine.is_playing() && view_hidden() && (arriving || !loading) && !peeking(frame.0) {
        return;
    }

    // Most frames most of a big map is unchanged: only parts whose properties
    // changed (the tree's touched log) are copied, and the whole workspace
    // is looked over only when the tree is another one or the camera jumps.
    let eye = cameras.iter().next().map(|(t, _)| t.translation());
    let fov = match cameras.iter().next().map(|(_, p)| p) {
        Some(Projection::Perspective(p)) => p.fov,
        _ => 70f32.to_radians(),
    };
    let lens = lens_reach(1.0, fov);
    let detail = engine.is_playing();
    let radius = if detail {
        quality.as_ref().map_or(f32::INFINITY, |q| lens_reach(q.view_distance(), fov) + 50.0)
    } else {
        f32::INFINITY
    };
    let limited = detail || radius.is_finite();
    let budget = if loading { SPAWN_BUDGET * 4 } else { SPAWN_BUDGET };
    let small = quality.as_ref().map_or(1.0, |q| q.small_part_reach());
    let tree_ptr = std::rc::Rc::as_ptr(&engine.tree) as usize;
    let (epoch, _) = tree.touched_since(sync.read);
    sync.frames += 1;
    let full = sync.tree != tree_ptr || sync.epoch != epoch || tree.touched_len() < sync.read;
    let jumped = limited
        && match (eye, sync.eye) {
            (Some(e), Some(old)) => e.distance(old) > JUMP,
            (a, b) => a.is_some() != b.is_some(),
        };
    sync.eye = eye;
    // Every part is read from the tree only when the logs don't reach back
    // to the last look. Otherwise parts that came or went (a game building
    // its world adds some nearly every frame) are found in the tree's log
    // of them, and the rest are known by where they are.
    let (arranged_epoch, came_or_went) = tree.arranged_since(sync.arranged_read);
    let anew =
        full || arranged_epoch != sync.arranged_epoch || came_or_went.len() >= 20_000 || sync.miscounted;

    let mut work = std::mem::take(&mut sync.work);
    let mut once = std::mem::take(&mut sync.once);
    work.clear();
    once.clear();
    // Surfaces that changed without their part changing.
    let mut resurfaced = Vec::new();
    let every_surface = sync.surface_changes(&tree, tree_ptr, &mut resurfaced);
    {
        let PartEntities(spawned, seen) = &mut *entities;
        if every_surface {
            sync.variants = playlibre_instance::surface::Variants::gather(&tree);
            seen.values_mut().for_each(|s| s.still = None);
            work.extend(spawned.keys().copied());
        } else {
            for id in resurfaced {
                if let Some(shown) = seen.get_mut(&id) {
                    shown.still = None;
                    work.push(id);
                }
            }
        }
    }
    if sync.frames.is_multiple_of(120) {
        let PartEntities(spawned, _) = &*entities;
        sync.part_appearance.retain(|part, _| spawned.contains_key(part));
        let PartSync { part_appearance, appearance_part, .. } = &mut *sync;
        appearance_part.retain(|_, part| part_appearance.contains_key(part));
    }
    // Like the reference platform's streaming: while playing, only parts within the
    // workspace's streaming radius of the camera are drawn, and new parts
    // come in nearest first, a batch a frame, so a big map opens at once
    // instead of building every part before the first frame.
    // Like the reference platform at lower graphics levels, small parts stop being drawn
    // sooner than big ones: a pebble far off can't be seen anyway.
    let range = Range { eye, radius, small: detail.then_some(small * lens) };

    // (After a full look, everything spawned is compared with its revision.)
    if !anew {
        let (_, touched) = tree.touched_since(sync.read);
        let PartEntities(spawned, seen) = &mut *entities;
        let mut moving = parts.p1();
        for id in touched {
            if let Some(shown) = seen.get_mut(id) {
                let (revision, still, pose) = tree.moved_to(*id).unwrap_or_default();
                if shown.revision == revision {
                    continue;
                }
                shown.changed = Some(sync.frames);
                // Only moved, as nearly all that change do: done here.
                if shown.still == Some(still)
                    && let Some((pos, orientation)) = pose
                    && let Ok(t) = moving.get_mut(shown.entity)
                    && sync.spots.moved(*id, &mut shown.at, to_bevy(pos))
                {
                    shown.revision = revision;
                    put_at(shown.entity, t, pos, shown.rotation(orientation), &mut motion);
                } else if once.insert(*id) {
                    work.push(*id);
                }
            } else if limited && sync.spots.at.contains_key(id) {
                if sync.spots.put(&tree, *id).is_some_and(|spot| range.reach(&spot) <= 1.0)
                    && once.insert(*id)
                {
                    work.push(*id);
                }
            } else if is_part_mesh(&tree, *id)
                && let Ok(Some(part)) = tree.parent(*id)
                && let Some(shown) = seen.get_mut(&part)
            {
                // A mesh that changes how its part is drawn (see `drawn_size`).
                shown.still = None;
                if once.insert(part) {
                    work.push(part);
                }
            }
        }
        once.clear();
        let mut fresh: Vec<InstanceId> = Vec::new();
        let off = playlibre_instance::server_camera(&tree);
        for id in came_or_went {
            if !once.insert(*id) {
                continue;
            }
            let mut ids = tree.descendants(*id).unwrap_or_default();
            ids.push(*id);
            for id in ids {
                let live = tree.class(id).is_ok_and(|c| c.is_a(ClassKind::Part))
                    && !tree.is_destroyed(id).unwrap_or(true)
                    && tree.is_descendant_of(id, tree.workspace()).unwrap_or(false)
                    && !playlibre_instance::kept_off(&tree, &off, id);
                if live {
                    let spot = sync.spots.put(&tree, id);
                    if !spawned.contains_key(&id) && spot.is_some_and(|s| range.reach(&s) <= 1.0) {
                        fresh.push(id);
                    }
                    continue;
                }
                sync.spots.remove(id);
                if let Some(entity) = spawned.remove(&id) {
                    commands.entity(entity).despawn();
                    seen.remove(&id);
                }
            }
            // A mesh object put in a part already drawn.
            if is_part_mesh(&tree, *id)
                && let Ok(Some(part)) = tree.parent(*id)
                && let Some(shown) = seen.get_mut(&part)
            {
                shown.still = None;
                work.push(part);
            }
        }
        if !jumped {
            // Parts that just came in range all spawn, however many (the view
            // keeps up with the world as it arrives); what's left of the budget
            // goes to the nearest of the parts still waiting.
            let mut room = budget.saturating_sub(fresh.len());
            while room > 0
                && let Some(id) = sync.backlog.pop()
            {
                if sync.spots.get(id).is_some_and(|s| !s.shown) {
                    fresh.push(id);
                    room -= 1;
                }
            }
            sync.pending = !sync.backlog.is_empty();
            work.append(&mut fresh);
        }
    }
    sync.tree = tree_ptr;
    sync.epoch = tree.touched_epoch();
    sync.read = tree.touched_len();
    let PartEntities(spawned, seen) = &mut *entities;
    if anew {
        sync.spots.clear();
        let off = playlibre_instance::server_camera(&tree);
        for id in tree.descendants_of_class(tree.workspace(), ClassKind::Part) {
            if !playlibre_instance::kept_off(&tree, &off, id) {
                sync.spots.put(&tree, id);
            }
        }
        spawned.retain(|id, entity| {
            let keep = sync.spots.at.contains_key(id);
            if keep {
                sync.spots.show(*id, true);
                if seen.get(id).map(|s| s.revision) != Some(tree.revision(*id).unwrap_or(0)) {
                    work.push(*id);
                }
            } else {
                commands.entity(*entity).despawn();
                seen.remove(id);
            }
            keep
        });
    }

    // Which parts came in range or went out of it: a few of them looked at
    // each frame, or all after a jump.
    let whole = anew || jumped;
    let count = sync.spots.ids.len();
    if sync.roll_at >= count {
        sync.roll_at = 0;
    }
    let looked = if whole {
        0..count
    } else if beat.due() {
        sync.roll_at..(sync.roll_at + count / ROLL_BEATS + 1).min(count)
    } else {
        sync.roll_at..sync.roll_at
    };
    sync.roll_at = looked.end;
    let mut fresh: Vec<(f32, InstanceId)> = Vec::new();
    if limited || whole {
        let sync = &mut *sync;
        for at in looked {
            let spot = &mut sync.spots.spots[at];
            let reach = range.reach(spot);
            if spot.shown {
                // (A little past the range, so edges don't flicker.)
                if !limited || reach <= 1.1 {
                    continue;
                }
                let id = sync.spots.ids[at];
                let moving = seen
                    .get(&id)
                    .and_then(|s| s.changed)
                    .is_some_and(|frame| sync.frames - frame < MOVING_FRAMES);
                if whole || !moving {
                    spot.shown = false;
                    if let Some(entity) = spawned.remove(&id) {
                        commands.entity(entity).despawn();
                        seen.remove(&id);
                    }
                }
            } else if reach <= 1.0 {
                fresh.push((reach, sync.spots.ids[at]));
            }
        }
    }
    if whole {
        sync.pending = fresh.len() > budget;
        sync.backlog.clear();
        if sync.pending {
            // Farthest first: the nearest come off the end, a budget a frame.
            fresh.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
            let now = fresh.split_off(fresh.len() - budget);
            sync.backlog = fresh.into_iter().map(|(_, id)| id).collect();
            fresh = now;
        }
    }
    work.extend(fresh.into_iter().map(|(_, id)| id));

    // To be sure the logs left nothing out, each part is also held against
    // the tree now and then.
    if !whole && beat.due() {
        if sync.check_at >= count {
            sync.check_at = 0;
            let off = playlibre_instance::server_camera(&tree);
            let hidden: usize =
                off.iter().map(|r| tree.descendants_of_class(*r, ClassKind::Part).len()).sum();
            sync.miscounted =
                tree.descendants_of_class(tree.workspace(), ClassKind::Part).len() != count + hidden;
        }
        let end = (sync.check_at + count / CHECK_BEATS + 1).min(count);
        for id in &sync.spots.ids[sync.check_at..end] {
            if seen.get(id).is_some_and(|s| s.revision != tree.revision(*id).unwrap_or(0)) {
                work.push(*id);
            }
        }
        sync.check_at = end;
    } else if whole {
        sync.miscounted = false;
    }
    sync.arranged_epoch = tree.arranged_epoch();
    sync.arranged_read = tree.arranged_len();
    VIEW_FILLING.store(sync.pending, std::sync::atomic::Ordering::Relaxed);

    let mut parts = parts.p0();
    for id in work.drain(..) {
        let revision = tree.revision(id).unwrap_or(0);
        let still = tree.still_revision(id).ok();
        // (Not in the workspace any more: it may have changed, then gone.)
        if !sync.spots.at.contains_key(&id) {
            continue;
        }
        let Some(spot) = sync.spots.put(&tree, id) else {
            continue;
        };
        // Only moved: nothing else about it needs reading.
        if let Some(shown) = seen.get_mut(&id)
            && shown.still.is_some()
            && shown.still == still
            && let Ok((t, ..)) = parts.get_mut(shown.entity)
        {
            if shown.revision != revision {
                shown.revision = revision;
                let (pos, orientation) = tree.pose(id).unwrap_or_default();
                put_at(shown.entity, t, pos, shown.rotation(orientation), &mut motion);
            }
            continue;
        }
        let (Some(pos), Some(size)) =
            (tree.get_vec3(id, Property::Position), tree.get_vec3(id, Property::Size))
        else {
            continue;
        };
        let color =
            tree.get_color(id, Property::Color).map(|c| Color::srgb(c.r, c.g, c.b)).unwrap_or(Color::WHITE);
        // A local modifier (set by camera scripts to see through walls) fades
        // the part further, as on the reference platform.
        let modifier = match tree.get_extra(id, "LocalTransparencyModifier") {
            Ok(Some(playlibre_instance::PropertyValue::Number(m))) => m.clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        let own = tree.get_number(id, Property::Transparency).unwrap_or(0.0) as f32;
        let transparency = 1.0 - (1.0 - own) * (1.0 - modifier);
        let material = match tree.get_enum(id, Property::Material) {
            Some(EnumValue::Material(m)) => m,
            _ => Material::Plastic,
        };
        let mesh_file =
            PartMeshFile(tree.get_str(id, Property::MeshId).unwrap_or_default().trim().to_owned());
        let mesh_texture =
            PartMeshTexture(tree.get_str(id, Property::MeshTexture).unwrap_or_default().trim().to_owned());
        // A model is stretched over the part's whole box.
        let mut shape = if mesh_file.0.is_empty() { tree.part_shape(id) } else { PartShape::Block };
        let drawn = drawn_size(&tree, id, size);
        if drawn != size {
            // A head mesh: drawn as a character's head is.
            shape = PartShape::Block;
        }
        let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
        let mut transform = part_transform(pos, drawn, orientation, shape);
        let (mut mesh_file, mut mesh_texture) = (mesh_file, mesh_texture);
        let look = if drawn == size { mesh_look(&tree, id) } else { None };
        // (A mesh object in it can change or leave without the part changing.)
        let still = still.filter(|_| drawn == size && look.is_none());
        let turn = (orientation, crate::physics::orientation_quat(orientation));
        let shown = |entity: Entity, changed| Shown { revision, still, entity, at: 0, changed, turn };
        if let Some(look) = look {
            let stretched = to_bevy(size).max(Vec3::splat(0.01)) * look.scale;
            let mut scale = stretched;
            match look.kind {
                "FileMesh" if !look.file.is_empty() => {
                    mesh_file = PartMeshFile(format!("{}{NATURAL}", look.file));
                    shape = PartShape::Block;
                    scale = look.scale;
                }
                "FileMesh" => {}
                "Sphere" => {
                    mesh_file = PartMeshFile::default();
                    shape = PartShape::Ball;
                }
                "Cylinder" => {
                    mesh_file = PartMeshFile::default();
                    shape = PartShape::Cylinder;
                }
                "CylinderMesh" => {
                    mesh_file = PartMeshFile::default();
                    shape = PartShape::Cylinder;
                    transform.rotation *= Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
                    scale = Vec3::new(stretched.y, stretched.x, stretched.z);
                }
                "Wedge" => {
                    mesh_file = PartMeshFile::default();
                    shape = PartShape::Wedge;
                }
                "Head" | "CornerWedge" => {
                    scale = part_transform(pos, size, orientation, shape).scale * look.scale;
                }
                _ => {
                    mesh_file = PartMeshFile::default();
                    shape = PartShape::Block;
                }
            }
            transform.scale = scale;
            transform.translation += transform.rotation * look.offset;
            if !look.texture.is_empty() {
                mesh_texture = PartMeshTexture(look.texture);
            }
        }
        let flat = matches!(shape, PartShape::Block | PartShape::Wedge)
            && mesh_file.0.is_empty()
            && mesh_texture.0.is_empty();
        let texture_repeat =
            if flat { 0.0 } else { (size.x.max(size.y).max(size.z) / TEXTURE_STUDS).max(0.25) };
        let reflectance = tree.get_number(id, Property::Reflectance).unwrap_or(0.0) as f32;
        let shadow = tree.get_bool(id, Property::CastShadow) != Some(false) && transparency < 0.95;
        let appearance =
            PartAppearance { color, transparency, material, texture_repeat, reflectance, shadow };
        let name = tree.name(id).unwrap_or_default();
        let geometry = PartGeometry(shape);
        let surface = PartSurface(
            playlibre_instance::surface::surface_of(&tree, id, &sync.variants).map(std::sync::Arc::new),
        );
        let anchored = tree.get_bool(id, Property::Anchored) == Some(true);
        sync.note_surface(id, &surface);

        match spawned.get(&id).and_then(|e| parts.get_mut(*e).ok()) {
            Some((mut t, mut a, mut n, mut g, mut m, mut mt, mut sf, fixed, entity)) => {
                let mut what = 0;
                let mut changed = |did: bool, flag: u16| what |= if did { flag } else { 0 };
                changed(m.set_if_neq(mesh_file), part_changes::FILE);
                changed(mt.set_if_neq(mesh_texture), part_changes::PICTURE);
                changed(sf.set_if_neq(surface), part_changes::SURFACE);
                changed(a.set_if_neq(appearance), part_changes::LOOK);
                changed(g.set_if_neq(geometry), part_changes::SHAPE);
                changed(anchored != fixed, part_changes::ANCHOR);
                dress.note(entity, what);
                if *t != transform {
                    motion.note_move(entity, *t);
                    *t = transform;
                }
                // (Compared first: a part that moves every frame keeps its name.)
                if n.0 != name {
                    n.0 = name.to_owned();
                }
                if anchored != fixed {
                    if anchored {
                        commands.entity(entity).insert(PartAnchored);
                    } else {
                        commands.entity(entity).remove::<PartAnchored>();
                    }
                }
                let changed = seen.get(&id).and_then(|s| s.changed);
                seen.insert(id, shown(entity, changed));
            }
            None if !spawned.contains_key(&id) && (!limited || range.reach(&spot) <= 1.1) => {
                // (All at once: each piece added later moves the entity.)
                let pieces = (
                    PartLink(id),
                    PartName(name.to_owned()),
                    transform,
                    appearance,
                    geometry,
                    mesh_file,
                    mesh_texture,
                    surface,
                );
                let placed = crate::moving::first_place(&transform);
                let entity = match (dress.first_look(&appearance, shape), anchored) {
                    (Some(look), true) => commands.spawn((pieces, look, placed, PartAnchored)),
                    (Some(look), false) => commands.spawn((pieces, look, placed)),
                    (None, true) => commands.spawn((pieces, PartAnchored)),
                    (None, false) => commands.spawn(pieces),
                }
                .id();
                if !shadow {
                    commands.entity(entity).insert(bevy::light::NotShadowCaster);
                }
                dress.note(entity, part_changes::FRESH);
                spawned.insert(id, entity);
                sync.spots.show(id, true);
                seen.insert(id, shown(entity, None));
            }
            None => {} // out of range, or spawned this frame and commands not applied yet
        }
    }
    sync.work = work;
    sync.once = once;
}

// ---------------------------------------------------------------------------
// Rendering and cameras
// ---------------------------------------------------------------------------

/// Gives new and changed parts their meshes and materials, right before
/// [`PostUpdate`].
///
/// Each of its systems waits for the one before, and most of them have
/// nothing to do in a frame. In PostUpdate every step of that was handed to
/// another thread, which took longer than the work itself.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DressParts;

/// Draws parts, adds a light, and drives the [`CameraRig`] camera.
pub struct RenderPlugin;

impl Plugin for RenderPlugin {
    fn build(&self, app: &mut App) {
        playlibre_script::drawn::set_loaders(
            |name| crate::pictures::decode_png(&crate::pictures::bytes_for(name)?),
            crate::mesh_files::corners,
        );
        let mut dressing = Schedule::new(DressParts);
        dressing.set_executor(SingleThreadedExecutor::new());
        app.add_schedule(dressing);
        app.world_mut().resource_mut::<MainScheduleOrder>().insert_before(PostUpdate, DressParts);
        app.world_mut().register_disabling_component::<crate::clusters::InCluster>();
        app.add_systems(Startup, (setup_scene, crate::pictures::note_gpu_formats))
            .insert_resource(bevy::light::PointLightShadowMap { size: 1 })
            .init_resource::<crate::devices::VirtualInput>()
            .init_resource::<crate::devices::ScreenTouches>()
            .init_resource::<crate::devices::PadsInMenu>()
            .init_resource::<Walking>()
            .init_resource::<Turning>()
            .init_resource::<Trackpad>()
            .add_systems(Update, (camera_controls, play_input, forward_keys).chain().in_set(EngineSet::Input))
            .init_resource::<crate::mesh_files::MeshFiles>()
            .init_resource::<MeshTextures>()
            .init_resource::<crate::picture_stream::PictureStream>()
            .init_resource::<DrawnImages>()
            .init_resource::<SharedMaterials>()
            .init_resource::<crate::surfaces::SurfacePictures>()
            .init_resource::<crate::clusters::Clusters>()
            .init_resource::<crate::far::FarAreas>()
            .init_resource::<PartChanges>()
            .init_resource::<crate::skins::Skins>()
            .init_resource::<crate::worn::Worn>()
            .add_systems(
                DressParts,
                (
                    part_changes::note_changes,
                    update_materials,
                    update_meshes,
                    use_mesh_files,
                    model_detail,
                    shadow_twins,
                    shape_detail,
                    crate::surfaces::use_surfaces,
                    refresh_drawn_images,
                    use_mesh_textures,
                    crate::tint::tint_parts,
                    crate::picture_stream::stream_pictures,
                    crate::skins::draw_skins,
                    crate::worn::fade_worn,
                    crate::clusters::cluster_parts,
                    crate::far::far_detail,
                    forget_unused_materials,
                )
                    .chain(),
            )
            // The camera moves in Update, right after the world, and its global
            // transform is brought up to date at once, so GUIs and name tags
            // drawn later this frame line up with where the camera is now.
            .add_systems(
                Update,
                (follow_camera, refresh_camera_global, hide_self_in_first_person, lock_cursor)
                    .chain()
                    .after(EngineSet::Sync),
            )
            .add_systems(Update, (sync_lights, draw_blasts, sync_ropes, sync_decals).after(EngineSet::Sync))
            .add_plugins(MaterialPlugin::<DecalMaterial>::default())
            .add_systems(Update, cover_view)
            .add_systems(
                Update,
                crate::terrain_view::sync_terrain.after(EngineSet::Sync).after(refresh_camera_global),
            )
            .add_systems(Update, update_lighting.after(EngineSet::Sync))
            .add_systems(Update, fit_shadows.after(update_lighting).after(auto_quality))
            .init_resource::<FogEnd>()
            .init_resource::<GraphicsQuality>()
            .init_resource::<SelfFade>()
            .add_systems(Update, auto_quality.after(EngineSet::Sync))
            .add_plugins((crate::effects::EffectsPlugin, crate::sounds::SoundPlugin));
        #[cfg(debug_assertions)]
        app.add_systems(
            DressParts,
            part_changes::check_noted.after(part_changes::note_changes).before(update_materials),
        );
        crate::between::build(app);
        crate::view_effects::build(app);
        crate::bevy_shaders::build(app);
        crate::occlusion::build(app);
        crate::grass::build(app);
        crate::ahead::build(app);
        crate::blobs::build(app);
    }

    fn finish(&self, app: &mut App) {
        crate::moving::build(app);
        crate::seen::build(app);
        crate::ready::add(app);
        crate::pipelines::add(app);
        crate::rehearse::build(app);
        crate::schedules::build(app);
        // (The light itself says when it changes.)
        crate::again::leave_unwatched::<LightLink>(app);
        crate::schedules::build_update(app);
    }
}

/// One unit-sized mesh per part shape.
#[derive(Resource)]
pub(crate) struct PartMeshes {
    pub(crate) block: Handle<Mesh>,
    pub(crate) ball: Handle<Mesh>,
    pub(crate) cylinder: Handle<Mesh>,
    pub(crate) wedge: Handle<Mesh>,
    /// Rougher balls and cylinders, for parts far from the camera.
    balls: [(f32, Handle<Mesh>); 4],
    cylinders: [(f32, Handle<Mesh>); 3],
    /// A 1 by 1 square facing +Z, for decals.
    pub(crate) quad: Handle<Mesh>,
    pub(crate) clothes: [Handle<Mesh>; 4],
}

impl PartMeshes {
    pub(crate) fn get(&self, shape: PartShape) -> Handle<Mesh> {
        match shape {
            PartShape::Block => self.block.clone(),
            PartShape::Ball => self.ball.clone(),
            PartShape::Cylinder => self.cylinder.clone(),
            PartShape::Wedge => self.wedge.clone(),
        }
    }

    /// The rough copies of `shape`'s mesh, and how many times its size away
    /// each is drawn from on the reference screen (see [`detail_scale`]).
    fn rough(&self, shape: PartShape) -> &[(f32, Handle<Mesh>)] {
        match shape {
            PartShape::Ball => &self.balls,
            PartShape::Cylinder => &self.cylinders,
            _ => &[],
        }
    }

    pub(crate) fn is_rough(&self, mesh: &Handle<Mesh>) -> bool {
        self.balls.iter().chain(&self.cylinders).any(|(_, rough)| rough == mesh)
    }
}

/// Packs a mesh that is only drawn, never read back, into fewer bytes for
/// the graphics chip (28 bytes a corner instead of 48 with colours, 20
/// instead of 32 without): normals as two 16-bit numbers, texture
/// positions and colours as 16-bit fractions, and 16-bit indices when
/// there are few enough corners. Texture positions stay full size when
/// they span so far that a step would show (a wobbling texture), and with
/// WebGL 2, where each mesh with packed ones needs a bind group of its own.
/// On a phone (see [`SMALL_PLACES`]) places are 16-bit fractions of the
/// mesh's bounds too: 8 bytes a corner instead of 12. Triangles and corners
/// are put in the order the graphics chip reads best (see [`crate::vertex_order`]).
pub(crate) fn pack_mesh(mesh: &mut Mesh) {
    use bevy::mesh::{AttributeQuantization, VertexAttributeValues};
    crate::vertex_order::order(mesh);
    let uv_span = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(v)) => {
            let (lo, hi) = v
                .iter()
                .fold((Vec2::MAX, Vec2::MIN), |(lo, hi), p| (lo.min(Vec2::from(*p)), hi.max(Vec2::from(*p))));
            (hi - lo).max_element()
        }
        _ => f32::INFINITY,
    };
    let _ = mesh.compress_normals();
    let _ = mesh.compress_tangents();
    if uv_span <= 64.0 && !WEBGL {
        let _ = mesh.compress_uv0();
    }
    if mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_some() {
        let _ = mesh.quantize_colors(AttributeQuantization::Unorm16);
    }
    if SMALL_PLACES.load(std::sync::atomic::Ordering::Relaxed) && !WEBGL {
        let _ = mesh.compress_positions();
    }
    mesh.compress_indices();
}

/// Whether [`pack_mesh`] packs places too: on phones and tablets, whose
/// graphics chips read every byte of a corner from slow shared memory.
pub static SMALL_PLACES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(cfg!(any(target_os = "android", target_os = "ios")));

/// Whether the game's GUI covers the whole 3D view with something solid
/// (a loading screen): then the view isn't drawn at all, and the frames it
/// saves go to the game.
pub static VIEW_COVERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The host app drew a game's own mouse pointer picture this frame
/// (UserInputService.MouseIcon and the like), so the system pointer hides.
pub static CURSOR_DRAWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static VIEW_FILLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set by the app while its own loading screen covers the whole view: the
/// world isn't drawn behind it (parts still come into the view, so it is
/// ready when the screen goes), and a joined game takes in the host's world
/// in bigger pieces a frame.
pub static LOADING_SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The most frames a second the app draws, when it holds back to save
/// power; 0 when it doesn't.
pub static FPS_CAP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Set by the app while frames wait for the screen's refresh (VSync), so
/// automatic graphics doesn't aim for more frames than the screen shows.
pub static SCREEN_PACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set by the app while its menus cover the whole window.
pub static MENU_SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static LOOK_CHANGES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether the 3D view isn't being drawn: a loading screen covers it, or
/// the game turned 3D rendering off.
pub fn view_hidden() -> bool {
    VIEW_COVERED.load(std::sync::atomic::Ordering::Relaxed)
        || !playlibre_script::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed)
}

const PEEK_EVERY: u32 = 10;

fn peeking(frame: u32) -> bool {
    frame.is_multiple_of(PEEK_EVERY)
}

fn cover_view(mut cameras: Query<&mut Camera, With<CameraRig>>, frame: Res<bevy::diagnostic::FrameCount>) {
    let hidden = if VIEW_COVERED.load(std::sync::atomic::Ordering::Relaxed) {
        !peeking(frame.0)
    } else {
        !playlibre_script::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed)
    };
    let covered = hidden
        || LOADING_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
        || MENU_SCREEN.load(std::sync::atomic::Ordering::Relaxed);
    for mut camera in &mut cameras {
        if camera.is_active == covered {
            camera.is_active = !covered;
        }
    }
}

/// Generated surface textures for the textured materials.
#[derive(Resource)]
pub(crate) struct MaterialTextures {
    wood: Handle<Image>,
    brick: Handle<Image>,
    grass: Handle<Image>,
    sand: Handle<Image>,
    rock: Handle<Image>,
    snow: Handle<Image>,
    planks: Handle<Image>,
    concrete: Handle<Image>,
    pavement: Handle<Image>,
    slate: Handle<Image>,
    granite: Handle<Image>,
    marble: Handle<Image>,
    cobble: Handle<Image>,
    pebble: Handle<Image>,
    plate: Handle<Image>,
    rust: Handle<Image>,
    fabric: Handle<Image>,
    metal: Handle<Image>,
    /// Ripples, scrolled along on terrain water so it is seen to flow.
    pub(crate) water: Handle<Image>,
    ground: [Handle<Image>; 4],
}

impl MaterialTextures {
    /// The pixel texture terrain of `material` is drawn with.
    pub(crate) fn ground(&self, material: Material) -> Option<Handle<Image>> {
        let i = match material {
            Material::Water => return None,
            Material::Sand | Material::Salt | Material::Sandstone | Material::Limestone => 1,
            Material::Rock
            | Material::Slate
            | Material::Basalt
            | Material::Granite
            | Material::Cobblestone
            | Material::Pebble
            | Material::CrackedLava
            | Material::Concrete
            | Material::Asphalt
            | Material::Pavement => 2,
            Material::Snow | Material::Ice | Material::Glacier => 3,
            _ => 0,
        };
        Some(self.ground[i].clone())
    }
}

/// A unit block, its texture upright on every side.
pub(crate) fn block_mesh() -> Mesh {
    use bevy::mesh::VertexAttributeValues;
    let mut mesh = Mesh::from(Cuboid::new(1.0, 1.0, 1.0));
    let uvs = match (mesh.attribute(Mesh::ATTRIBUTE_POSITION), mesh.attribute(Mesh::ATTRIBUTE_NORMAL)) {
        (Some(VertexAttributeValues::Float32x3(p)), Some(VertexAttributeValues::Float32x3(n))) => {
            p.iter().zip(n).map(|(p, n)| flat_uv(Vec3::from(*p), Vec3::from(*n))).collect::<Vec<_>>()
        }
        _ => return mesh,
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh
}

/// Where in its texture a corner of a unit shape is.
fn flat_uv(p: Vec3, normal: Vec3) -> [f32; 2] {
    let uv = if normal.x.abs() > 0.5 {
        Vec2::new(-p.z * normal.x.signum(), -p.y)
    } else if normal.y.abs() > 0.9 {
        Vec2::new(p.x, p.z)
    } else {
        Vec2::new(p.x, -p.y)
    };
    (uv + Vec2::splat(0.5)).to_array()
}

/// A unit ramp: full height at +Z, sloping down to -Z.
fn wedge_mesh() -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let h = 0.5;
    let slope = Vec3::new(0.0, 1.0, -1.0).normalize();
    // (corners, normal, uvs) for each face.
    let faces: [(Vec<Vec3>, Vec3); 5] = [
        (
            vec![Vec3::new(-h, -h, -h), Vec3::new(h, -h, -h), Vec3::new(h, -h, h), Vec3::new(-h, -h, h)],
            Vec3::NEG_Y,
        ),
        (vec![Vec3::new(-h, -h, h), Vec3::new(h, -h, h), Vec3::new(h, h, h), Vec3::new(-h, h, h)], Vec3::Z),
        (vec![Vec3::new(-h, -h, -h), Vec3::new(h, -h, -h), Vec3::new(h, h, h), Vec3::new(-h, h, h)], slope),
        (vec![Vec3::new(-h, -h, -h), Vec3::new(-h, -h, h), Vec3::new(-h, h, h)], Vec3::NEG_X),
        (vec![Vec3::new(h, -h, -h), Vec3::new(h, -h, h), Vec3::new(h, h, h)], Vec3::X),
    ];
    let (mut positions, mut normals, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (corners, normal) in faces {
        let base = positions.len() as u32;
        for c in &corners {
            positions.push(c.to_array());
            normals.push(normal.to_array());
            uvs.push(flat_uv(*c, normal));
        }
        for k in 1..corners.len() as u32 - 1 {
            let (a, b, c) = (corners[0], corners[k as usize], corners[k as usize + 1]);
            // Wind counter-clockwise as seen from outside.
            if (b - a).cross(c - a).dot(normal) >= 0.0 {
                indices.extend([base, base + k, base + k + 1]);
            } else {
                indices.extend([base, base + k + 1, base + k]);
            }
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// A cheap repeatable hash for texture noise.
fn noise(x: u32, y: u32, seed: u32) -> f32 {
    let mut n = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ seed.wrapping_mul(2_246_822_519);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    (n ^ (n >> 16)) as f32 / u32::MAX as f32
}

/// Smooth noise that repeats every `period` cells (so textures tile):
/// random values on a grid, blended with a smooth curve.
fn tile_noise(x: f32, y: f32, period: u32, seed: u32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (x - fx, y - fy);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let p = period.max(1) as i64;
    let at = |ix: i64, iy: i64| noise(ix.rem_euclid(p) as u32, iy.rem_euclid(p) as u32, seed);
    let (ix, iy) = (fx as i64, fy as i64);
    let top = at(ix, iy) + (at(ix + 1, iy) - at(ix, iy)) * sx;
    let bottom = at(ix, iy + 1) + (at(ix + 1, iy + 1) - at(ix, iy + 1)) * sx;
    top + (bottom - top) * sy
}

/// Layers of [`tile_noise`], each twice as fine and half as strong, from
/// `cells` cells across the texture (0 to 1, about 0.5 on average).
fn fbm(u: f32, v: f32, cells: u32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut weight, mut total, mut n) = (0.0, 1.0, 0.0, cells);
    for o in 0..octaves {
        sum += tile_noise(u * n as f32, v * n as f32, n, seed.wrapping_add(o * 101)) * weight;
        total += weight;
        weight *= 0.5;
        n *= 2;
    }
    sum / total
}

/// Noise drawn out along the texture, `along` cells that way by `across`.
fn streaks(u: f32, v: f32, along: u32, across: u32, seed: u32) -> f32 {
    let at = |n: u32, seed: u32| {
        let (x, y) = (u * (along * n) as f32, v * (across * n) as f32);
        let (fx, fy) = (x.floor(), y.floor());
        let (tx, ty) = (x - fx, y - fy);
        let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
        let cell =
            |dx: u32, dy: u32| noise((fx as u32 + dx) % (along * n), (fy as u32 + dy) % (across * n), seed);
        let top = cell(0, 0) + (cell(1, 0) - cell(0, 0)) * sx;
        let bottom = cell(0, 1) + (cell(1, 1) - cell(0, 1)) * sx;
        top + (bottom - top) * sy
    };
    at(1, seed) * 0.6 + at(2, seed + 1) * 0.4
}

/// Rounded stones, about `cells` across, with dark gaps between.
fn stones(u: f32, v: f32, cells: u32, seed: u32) -> f32 {
    let (x, y) = (u * cells as f32, v * cells as f32);
    let (cx, cy) = (x as i64, y as i64);
    let (mut near, mut next, mut tone) = (f32::MAX, f32::MAX, 0.0);
    for iy in cy - 1..=cy + 1 {
        for ix in cx - 1..=cx + 1 {
            let (wx, wy) = (ix.rem_euclid(cells as i64) as u32, iy.rem_euclid(cells as i64) as u32);
            let px = ix as f32 + 0.2 + noise(wx, wy, seed) * 0.6;
            let py = iy as f32 + 0.2 + noise(wx, wy, seed + 1) * 0.6;
            let d = (px - x).hypot(py - y);
            if d < near {
                (near, next, tone) = (d, near, noise(wx, wy, seed + 2));
            } else {
                next = next.min(d);
            }
        }
    }
    let gap = smoothstep(0.04, 0.22, next - near);
    0.42 + gap * (0.36 + tone * 0.16) + (0.5 - near).max(0.0) * 0.12
}

/// Studs a surface texture covers.
pub(crate) const TEXTURE_STUDS: f32 = 8.0;

/// How wide and high the side of a block or wedge facing `normal` is, the
/// way its texture lies. `surface.wesl` does the same.
pub(crate) fn face_size(size: Vec3, normal: Vec3) -> Vec2 {
    let facing = normal.abs();
    if facing.x > 0.9 {
        return Vec2::new(size.z, size.y);
    }
    let along = |on: f32, length: f32| if on > 0.01 { length } else { 0.0 };
    Vec2::new(size.x, along(facing.z, size.y).hypot(along(facing.y, size.z)))
}

/// Pixels across a surface texture (32 a stud).
const TEXTURE_SIZE: u32 = 256;

/// Coarse pixels across a terrain texture, which covers 8 studs.
const GROUND_SIZE: u32 = 64;

/// A terrain texture: a coarse pixel per eighth of a stud, kept sharp by
/// drawing each one 4 by 4, with a faint line round each 4-stud cell.
fn ground_texture(shade: impl Fn(u32, u32) -> f32) -> Image {
    let fine = GROUND_SIZE * 4;
    make_sized_texture(fine, |u, v| {
        let (x, y) = ((u * GROUND_SIZE as f32) as u32, (v * GROUND_SIZE as f32) as u32);
        let cell = GROUND_SIZE / 2;
        let line = x % cell == 0 || y % cell == 0;
        shade(x, y) * if line { 0.9 } else { 1.0 }
    })
}

fn ground_textures() -> [Image; 4] {
    let grass = ground_texture(|x, y| {
        let patch = fbm(x as f32 / GROUND_SIZE as f32, y as f32 / GROUND_SIZE as f32, 4, 2, 43);
        0.78 + noise(x, y, 47) * 0.16 + patch * 0.1
    });
    let sand = ground_texture(|x, y| {
        let patch = fbm(x as f32 / GROUND_SIZE as f32, y as f32 / GROUND_SIZE as f32, 3, 2, 53);
        0.86 + noise(x, y, 59) * 0.08 + patch * 0.06
    });
    let rock = ground_texture(|x, y| {
        let blotch = fbm(x as f32 / GROUND_SIZE as f32, y as f32 / GROUND_SIZE as f32, 4, 3, 61);
        let fine = noise(x / 2, y / 2, 67);
        0.68 + blotch * 0.22 + fine * 0.1
    });
    let snow = ground_texture(|x, y| 0.93 + noise(x, y, 71) * 0.07);
    [grass, sand, rock, snow]
}

/// A greyscale texture that tints the part's colour, made from `shade`
/// (given where in the texture, 0 to 1 each way), smooth and with
/// mipmaps so it stays calm far away.
fn make_texture(shade: impl Fn(f32, f32) -> f32) -> Image {
    make_sized_texture(TEXTURE_SIZE, shade)
}

fn make_sized_texture(size: u32, shade: impl Fn(f32, f32) -> f32) -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
    let mut level: Vec<f32> = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let (u, v) = ((x as f32 + 0.5) / size as f32, (y as f32 + 0.5) / size as f32);
            level.push(shade(u, v).clamp(0.0, 1.0));
        }
    }
    // Every mip level, each half the last (averaging 2 x 2 pixels).
    let mut data = Vec::new();
    let mut side = size;
    let mut levels = 0;
    loop {
        for &g in &level {
            let v = (g * 255.0).round() as u8;
            data.extend([v, v, v, 255]);
        }
        levels += 1;
        if side == 1 {
            break;
        }
        let half = side / 2;
        let mut next = Vec::with_capacity((half * half) as usize);
        for y in 0..half {
            for x in 0..half {
                let i = |dx: u32, dy: u32| level[((y * 2 + dy) * side + x * 2 + dx) as usize];
                next.push((i(0, 0) + i(1, 0) + i(0, 1) + i(1, 1)) * 0.25);
            }
        }
        level = next;
        side = half;
    }
    let first = (size * size * 4) as usize;
    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data[..first].to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    // The smaller levels follow the full-size one in the same data.
    image.texture_descriptor.mip_level_count = levels;
    image.data = Some(data);
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: crate::pictures::ANISOTROPY,
        ..default()
    });
    image
}

pub(crate) fn material_textures(images: &mut Assets<Image>) -> MaterialTextures {
    let wood = || {
        make_texture(|u, v| {
            let warp = fbm(u, v, 2, 3, 73) * 2.5;
            let grain = ((v * 12.0 + warp) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            let fine = streaks(u, v, 4, 64, 79);
            0.7 + grain * 0.12 + fine * 0.18
        })
    };
    // Planks a quarter of the texture wide, grain running along them.
    let planks = || {
        make_texture(|u, v| {
            let plank = (v * 4.0).floor();
            let across = v * 4.0 - plank;
            let warp = fbm(u, v, 2, 3, 7) * 3.0;
            let grain = ((across * 18.0 + warp + plank * 1.7) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            let fine = fbm(u * 1.0, v * 8.0, 4, 4, 9);
            let tone = 0.74 + noise(plank as u32, 0, 13) * 0.12;
            let seam = if !(0.025..=0.975).contains(&across) { -0.22 } else { 0.0 };
            // Each plank ends somewhere along its length.
            let end = ((u + noise(plank as u32, 1, 17)) * 2.0).fract();
            let butt = if end < 0.006 { -0.18 } else { 0.0 };
            tone + grain * 0.1 + fine * 0.1 + seam + butt
        })
    };
    // Bricks 1/4 wide and 1/8 high, every other row moved half a brick.
    let brick = || {
        make_texture(|u, v| {
            let row = (v * 8.0).floor();
            let shift = if (row as u32).is_multiple_of(2) { 0.0 } else { 0.125 };
            let col = ((u + shift) * 4.0).floor();
            let (bx, by) = (((u + shift) * 4.0).fract(), (v * 8.0).fract());
            let edge = bx.min(1.0 - bx * 1.0).min(by * 0.5).min((1.0 - by) * 0.5);
            let rough = fbm(u, v, 16, 3, 5);
            if edge < 0.025 {
                0.9 + rough * 0.08
            } else {
                let tone = 0.62 + noise(col as u32 & 3, row as u32, 11) * 0.2;
                let worn = (edge * 30.0).min(1.0);
                tone * (0.9 + 0.1 * worn) + (rough - 0.5) * 0.14
            }
        })
    };
    let grass = || {
        make_texture(|u, v| {
            let patches = fbm(u, v, 4, 3, 17);
            let blades = fbm(u, v, 64, 2, 19);
            0.62 + patches * 0.22 + blades * 0.18
        })
    };
    let sand = || {
        make_texture(|u, v| {
            let ripples = ((v * 10.0 + fbm(u, v, 3, 3, 21) * 2.0) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            let grains = noise((u * 256.0) as u32, (v * 256.0) as u32, 23);
            0.8 + ripples * 0.06 + fbm(u, v, 8, 3, 25) * 0.08 + grains * 0.06
        })
    };
    let rock = || {
        make_texture(|u, v| {
            let blotch = fbm(u, v, 3, 5, 29);
            // Thin dark cracks where a noise field crosses its middle.
            let ridge = (fbm(u, v, 4, 3, 31) - 0.5).abs();
            let crack = if ridge < 0.015 { -0.2 * (1.0 - ridge / 0.015) } else { 0.0 };
            0.6 + blotch * 0.32 + crack
        })
    };
    let concrete = || make_texture(|u, v| 0.76 + fbm(u, v, 3, 4, 83) * 0.14 + fbm(u, v, 64, 2, 89) * 0.12);
    let pavement = || {
        make_texture(|u, v| {
            let (x, y) = ((u * 2.0).fract(), (v * 2.0).fract());
            let edge = x.min(1.0 - x).min(y).min(1.0 - y);
            let tone = noise((u * 2.0) as u32, (v * 2.0) as u32, 97) * 0.06;
            let joint = if edge < 0.012 { -0.28 } else { 0.0 };
            0.78 + tone + fbm(u, v, 32, 3, 101) * 0.14 + joint
        })
    };
    let slate = || {
        make_texture(|u, v| {
            let h = streaks(u, v, 2, 12, 103) * 0.7 + fbm(u, v, 4, 5, 107) * 0.3;
            let step = (h * 5.0).fract();
            0.62 + streaks(u, v, 6, 48, 109) * 0.16 + step * 0.16 - if step < 0.08 { 0.1 } else { 0.0 }
        })
    };
    let granite = || {
        make_texture(|u, v| {
            let speck = fbm(u, v, 48, 2, 109);
            let dark = if speck < 0.36 { -0.22 } else { 0.0 };
            let light = if speck > 0.64 { 0.12 } else { 0.0 };
            0.8 + dark + light + fbm(u, v, 96, 1, 113) * 0.08
        })
    };
    let marble = || {
        make_texture(|u, v| {
            let vein = |cells: u32, seed: u32| 1.0 - (fbm(u, v, cells, 4, seed) - 0.5).abs() * 14.0;
            0.92 + fbm(u, v, 3, 3, 127) * 0.08 - vein(2, 131).max(0.0) * 0.2 - vein(4, 137).max(0.0) * 0.1
        })
    };
    let cobble = || make_texture(|u, v| stones(u, v, 8, 139));
    let pebble = || make_texture(|u, v| stones(u, v, 20, 149));
    let plate = || {
        make_texture(|u, v| {
            let (x, y) = (u * 12.0, v * 12.0);
            let (dx, dy) = (x.fract() - 0.5, y.fract() - 0.5);
            let turned = (x as u32 + y as u32).is_multiple_of(2);
            let (along, across) = if turned { (dx + dy, dx - dy) } else { (dx - dy, dx + dy) };
            let inside = 1.0 - (along / 0.62).powi(2) - (across / 0.2).powi(2);
            let raised = if inside > 0.0 { 0.1 - dy * 0.35 } else { 0.0 };
            0.8 + raised + fbm(u, v, 32, 2, 151) * 0.05
        })
    };
    let rust = || {
        make_texture(|u, v| {
            let patch = smoothstep(0.42, 0.6, fbm(u, v, 4, 5, 157));
            0.92 - patch * (0.14 + fbm(u, v, 48, 2, 163) * 0.24)
        })
    };
    let fabric = || {
        make_texture(|u, v| {
            let (x, y) = (u * 48.0, v * 48.0);
            let over = (x as u32 + y as u32).is_multiple_of(2);
            let t = if over { y.fract() } else { x.fract() };
            0.72 + (1.0 - (t * 2.0 - 1.0).powi(2)) * 0.2 + fbm(u, v, 24, 2, 167) * 0.08
        })
    };
    let metal = || make_texture(|u, v| 0.84 + streaks(u, v, 3, 96, 173) * 0.1 + fbm(u, v, 4, 3, 179) * 0.08);
    let snow = || make_texture(|u, v| 0.9 + fbm(u, v, 6, 4, 37) * 0.1);
    // Crossing ripples (whole numbers of waves across, so it tiles), light
    // where they crest.
    let water = || {
        make_texture(|u, v| {
            use std::f32::consts::TAU;
            let wave = |a: f32, b: f32, phase: f32| ((a * u + b * v) * TAU + phase).sin();
            let warp = fbm(u, v, 3, 3, 41) * 1.5;
            let h = wave(3.0, 1.0, warp) + wave(-2.0, 4.0, 1.3 + warp) * 0.7 + wave(5.0, -3.0, 2.1) * 0.4;
            let crest = (h / 2.1 * 0.5 + 0.5).clamp(0.0, 1.0);
            0.8 + crest * crest * 0.2
        })
    };
    let makers: [&(dyn Fn() -> Image + Sync); 19] = [
        &wood, &planks, &brick, &grass, &sand, &rock, &concrete, &pavement, &slate, &granite, &marble,
        &cobble, &pebble, &plate, &rust, &fabric, &metal, &snow, &water,
    ];
    let mut made = bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default)
        .scope(|pool| {
            for make in makers {
                pool.spawn(async move { make() });
            }
        })
        .into_iter();
    let mut next = || images.add(made.next().unwrap());
    MaterialTextures {
        wood: next(),
        planks: next(),
        brick: next(),
        grass: next(),
        sand: next(),
        rock: next(),
        concrete: next(),
        pavement: next(),
        slate: next(),
        granite: next(),
        marble: next(),
        cobble: next(),
        pebble: next(),
        plate: next(),
        rust: next(),
        fabric: next(),
        metal: next(),
        snow: next(),
        water: next(),
        ground: ground_textures().map(|i| images.add(i)),
    }
}

/// How the camera moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraMode {
    /// Free flight: hold right mouse to look, WASD to move, Q/E down/up.
    Fly,
    /// Orbit the character: hold right mouse to turn, scroll to zoom.
    Follow,
}

#[derive(Component, Debug, Clone, Copy)]
pub struct CameraRig {
    pub mode: CameraMode,
    pub yaw: f32,
    pub pitch: f32,
    /// Follow mode: distance behind the character (eased towards `zoom`).
    pub distance: f32,
    /// Follow mode: the distance the mouse wheel asked for.
    pub zoom: f32,
    /// Follow mode: how far away the camera is drawn, which walls can cut short.
    pub shown: f32,
    /// Follow mode: the character it last followed, to swing round behind a new one.
    pub following: Option<InstanceId>,
    /// Follow mode: how long the way behind the character has been clear
    /// (see [`crate::camera::steady`]).
    pub clear_for: f32,
    pub rise: f32,
    pub ground: Option<(InstanceId, f32)>,
    /// Follow mode: a script has taken the camera over (`CameraType.Scriptable`).
    pub scripted: bool,
    /// Follow mode: the position and orientation last given to scripts.
    pub told: Option<(playlibre_instance::Vec3, playlibre_instance::Vec3)>,
    /// Fly mode: studs per second.
    pub fly_speed: f32,
}

impl Default for CameraRig {
    fn default() -> Self {
        let d = crate::camera::START_DISTANCE;
        Self {
            mode: CameraMode::Fly,
            yaw: -0.6,
            pitch: -0.45,
            distance: d,
            zoom: d,
            shown: d,
            following: None,
            clear_for: 0.0,
            rise: 0.0,
            ground: None,
            scripted: false,
            told: None,
            fly_speed: 30.0,
        }
    }
}

impl CameraRig {
    pub fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }
}

fn setup_scene(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut images: ResMut<Assets<Image>>) {
    // Parts are unit meshes scaled by their Size.
    commands.insert_resource(PartMeshes {
        block: meshes.add(block_mesh()),
        ball: meshes.add(Sphere::new(0.5).mesh().uv(24, 14)),
        cylinder: meshes.add(cylinder_mesh(24)),
        wedge: meshes.add(wedge_mesh()),
        balls: [(16, 10), (12, 8), (8, 5), (6, 4)]
            .map(|(sides, rings)| (round_from(sides), meshes.add(Sphere::new(0.5).mesh().uv(sides, rings)))),
        cylinders: [16, 10, 6].map(|sides| (round_from(sides), meshes.add(cylinder_mesh(sides)))),
        quad: meshes.add(Rectangle::new(1.0, 1.0)),
        clothes: crate::clothes::Shape::ALL.map(|s| meshes.add(clothes_mesh(s))),
    });
    commands.insert_resource(material_textures(&mut images));
    let rig = CameraRig::default();
    commands.spawn((
        Camera3d::default(),
        bevy::core_pipeline::tonemapping::Tonemapping::AcesFitted,
        bevy::core_pipeline::core_3d::OneMainPass,
        bevy::render::camera::WindowFormat,
        rig,
        // Lighting's FogStart and FogEnd move this; by default it is too far away to see.
        bevy::pbr::DistanceFog {
            color: Color::srgb(0.75, 0.75, 0.75),
            falloff: bevy::pbr::FogFalloff::Linear { start: 0.0, end: 100_000.0 },
            ..default()
        },
        Transform::from_xyz(-18.0, 16.0, 24.0).with_rotation(rig.rotation()),
    ));
    commands.spawn((
        Sun,
        bevy::camera::visibility::RenderLayers::from_layers(&[0, SHADOW_LAYER]),
        DirectionalLight {
            illuminance: 9_000.0,
            shadow_maps_enabled: true,
            shadow_depth_bias: 0.3,
            shadow_normal_bias: 6.0,
            ..default()
        },
        // Three shadow cascades instead of four: each one draws every part
        // again, which a big map can't afford.
        bevy::light::CascadeShadowConfigBuilder {
            num_cascades: 3,
            first_cascade_far_bound: 50.0,
            maximum_distance: 800.0,
            ..default()
        }
        .build(),
        // Its size carries ShadowSoftness to the shader (see shadows.wesl).
        bevy::light::SunDisk { angular_size: 0.0, intensity: 0.0 },
        Transform::from_xyz(8.0, 20.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
        bevy::pbr::MovingShadows::default(),
    ));
    if !WEBGL {
        commands.spawn((
            SkyFill,
            DirectionalLight { illuminance: 0.0, shadow_maps_enabled: false, ..default() },
            Transform::from_xyz(0.0, 1.0, 0.0).looking_at(Vec3::ZERO, Vec3::Z),
        ));
    }
    commands.insert_resource(ClearColor(Color::srgb(0.42, 0.66, 0.96)));
}

/// How many times its size away a round shape with `sides` sides is
/// within a pixel of round on the reference screen.
fn round_from(sides: u32) -> f32 {
    0.5 * (1.0 - (std::f32::consts::PI / sides as f32).cos()) * REFERENCE_PIXELS
}

/// Pixels across a stud one stud from the camera on the reference screen:
/// 1080 pixels high, with a 70° view.
pub(crate) const REFERENCE_PIXELS: f32 = 771.3;

/// How much farther away a rough copy counts a part as being than it is:
/// 1 on the reference screen, more on one with fewer pixels (a phone, or
/// the view drawn smaller and scaled up), and more where a phone lets
/// rough copies be [`GraphicsQuality::detail_pixels`] out.
pub(crate) fn detail_scale(camera: &Camera, lens: &Projection, quality: Option<&GraphicsQuality>) -> f32 {
    let pixels = quality.map_or(1.0, GraphicsQuality::detail_pixels);
    let Projection::Perspective(lens) = lens else {
        return pixels;
    };
    let high = camera.physical_viewport_size().map_or(1080.0, |s| s.y.max(1) as f32);
    let per_stud = high / (2.0 * (lens.fov / 2.0).tan());
    pixels * REFERENCE_PIXELS / per_stud.max(1.0)
}

/// A cylinder along X, one stud across and long, with `sides` sides.
fn cylinder_mesh(sides: u32) -> Mesh {
    Cylinder::new(0.5, 1.0)
        .mesh()
        .resolution(sides)
        .build()
        .rotated_by(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))
}

/// The world's main light, moved by the time of day.
#[derive(Component)]
struct Sun;

#[derive(Component)]
struct SkyFill;

/// How much the 3D view draws, like the reference platform's graphics quality: 1 is the
/// least and 10 everything. On automatic it steps down when frames come
/// slower than it aims for (500 a second on computers, the screen's rate up
/// to 60 on phones) and back up once there is room again.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct GraphicsQuality {
    pub auto: bool,
    /// 1 to 10.
    pub level: u8,
    ceiling: u8,
    /// Frames a second to keep up.
    target: f32,
    average: f32,
    slow_for: f32,
    fast_for: f32,
    since_drop: f32,
    since_climb: Option<f32>,
    retry: f32,
    look: Option<u8>,
    applied: Option<(u8, bool)>,
    upscaled: bool,
    /// A phone or tablet: see [`GraphicsQuality::phone`].
    phone: bool,
    /// Drawing on the processor, without a graphics driver.
    software: bool,
    squeeze: usize,
    squeeze_wait: f32,
    since_squeeze: Option<f32>,
    heat: u8,
    low_end: bool,
    half: Option<f32>,
    half_retry: f32,
    since_half: Option<f32>,
    /// Seconds left before frames count again.
    settle: f32,
    /// A slow graphics card: see [`GraphicsQuality::weak_card`].
    weak: bool,
    /// See [`GraphicsQuality::set_busy`].
    busy: f32,
    /// See [`GraphicsQuality::browser`].
    browser: bool,
}

impl Default for GraphicsQuality {
    fn default() -> Self {
        Self::new(true, 6)
    }
}

impl GraphicsQuality {
    pub const MAX: u8 = 10;
    const VIEW_DISTANCE: [f32; 10] =
        [400.0, 500.0, 650.0, 800.0, 1000.0, 1250.0, 1500.0, 2000.0, 2500.0, 4000.0];
    const BROWSER_VIEW_DISTANCE: [f32; 10] =
        [350.0, 400.0, 500.0, 650.0, 800.0, 1000.0, 1250.0, 1600.0, 2500.0, 4000.0];
    const PHONE_VIEW_DISTANCE: [f32; 10] =
        [300.0, 350.0, 450.0, 550.0, 650.0, 800.0, 1000.0, 1250.0, 1500.0, 2000.0];
    const LIGHTS: [usize; 10] = [0, 0, 4, 8, 16, 32, usize::MAX, usize::MAX, usize::MAX, usize::MAX];
    const PARTICLES: [f32; 10] = [0.2, 0.3, 0.4, 0.5, 0.6, 0.75, 0.9, 1.0, 1.0, 1.0];
    const PHONE_PARTICLES: [usize; 10] = [400, 500, 600, 800, 1000, 1200, 1500, 2000, 2500, 3000];

    pub fn new(auto: bool, level: u8) -> Self {
        let level = level.clamp(1, Self::MAX);
        Self {
            auto,
            level,
            ceiling: Self::MAX,
            target: 60.0,
            average: 1.0 / 60.0,
            slow_for: 0.0,
            fast_for: 0.0,
            since_drop: 0.0,
            since_climb: None,
            retry: Self::RETRY,
            look: None,
            applied: None,
            upscaled: false,
            phone: false,
            software: false,
            squeeze: 0,
            squeeze_wait: Self::SQUEEZE_WAIT,
            since_squeeze: None,
            heat: 0,
            low_end: false,
            half: None,
            half_retry: Self::RETRY,
            since_half: None,
            settle: Self::SETTLE,
            weak: false,
            busy: 0.0,
            browser: false,
        }
    }

    const SETTLE: f32 = 3.0;
    const LOOK_FLOOR: u8 = 3;
    /// The lowest look automatic drops a slow card to: edges stay smooth.
    const WEAK_LOOK: u8 = 2;
    const LOOK_AT: u8 = 3;
    /// The highest level without corner shading, 4x edge smoothing or the
    /// biggest shadow maps.
    const LOOK_PLAIN: u8 = 7;
    const RETRY: f32 = 30.0;
    const RETRY_MAX: f32 = 300.0;
    /// The level automatic starts at with a slow graphics card.
    const WEAK_START: u8 = 3;
    /// Automatic climbs only while frames take less than this share of the
    /// time they have.
    const ROOM: f32 = 0.5;
    /// Stops counting frames for `seconds`.
    pub fn hold(&mut self, seconds: f32) {
        self.settle = self.settle.max(seconds);
        self.slow_for = 0.0;
        self.fast_for = 0.0;
        self.average = 1.0 / self.target;
    }

    /// For a slow graphics card (see [`slow_card`]): automatic starts
    /// without shadows instead of finding out from slow frames, and climbs
    /// from there.
    pub fn weak_card(&mut self) {
        self.weak = true;
        self.applied = None;
        self.target = self.target.min(60.0);
        if self.auto {
            self.level = self.level.min(Self::WEAK_START);
            self.look = self.look.map(|l| l.min(Self::WEAK_START));
        }
    }

    /// For drawing without a graphics driver: automatic starts at the
    /// lowest level and stays there.
    pub fn software(&mut self) {
        self.software = true;
        if self.auto {
            self.level = 1;
            self.ceiling = 1;
        }
    }

    /// For a phone or tablet, whose graphics chip does far less than a
    /// computer's: automatic starts low (no shadows) and climbs no higher
    /// than the middle, and bloom and edge smoothing, which cost phones the
    /// most, stay off unless a level of 8 or more is picked.
    pub fn phone(mut self) -> Self {
        self.phone = true;
        if self.auto {
            self.level = self.level.min(Self::PHONE_START);
            self.ceiling = Self::PHONE_TOP;
        }
        self
    }

    /// In a browser, where drawing costs far more: automatic starts lower,
    /// drops sooner, and goes down to drawing fewer pixels.
    pub fn browser(mut self) -> Self {
        self.browser = true;
        if self.auto {
            self.level = self.level.min(Self::BROWSER_START);
        }
        self
    }

    const BROWSER_START: u8 = 4;
    const PHONE_START: u8 = 3;
    const PHONE_TOP: u8 = 6;
    const PHONE_LIGHTS: usize = 8;
    const SQUEEZE: [f32; 4] = [1.0, 0.9, 0.8, 0.7];
    const SQUEEZE_WAIT: f32 = 4.0;
    const HEAT_TOP: [u8; 4] = [Self::MAX, 4, 3, 2];
    const LOW_END_TOP: u8 = 3;

    pub fn low_end(&mut self) {
        self.low_end = true;
        if self.auto {
            self.level = if self.phone { 1 } else { Self::WEAK_LOOK };
            self.ceiling = self.ceiling.min(Self::LOW_END_TOP);
            self.look = self.look.map(|_| self.level);
        }
    }

    /// How hot the phone is getting, 0 to 3: each step lowers the highest
    /// level and draws fewer pixels.
    pub fn set_heat(&mut self, heat: u8) {
        self.heat = heat.min(3);
    }

    pub fn half_rate(&self) -> bool {
        self.half.is_some()
    }

    fn squeeze_floor(&self) -> usize {
        usize::from(self.heat.min(2))
    }

    /// The highest level automatic climbs back to.
    fn top(&self) -> u8 {
        if self.software {
            1
        } else if self.phone {
            let top = if self.low_end { Self::LOW_END_TOP } else { Self::PHONE_TOP };
            top.min(Self::HEAT_TOP[usize::from(self.heat)])
        } else if self.low_end {
            Self::LOW_END_TOP
        } else {
            Self::MAX
        }
    }

    /// Switches to automatic, or to a fixed level.
    pub fn set(&mut self, auto: bool, level: u8) {
        let target = self.target;
        let average = self.average;
        let phone = self.phone;
        let software = self.software;
        let weak = self.weak;
        let busy = self.busy;
        let browser = self.browser;
        let heat = self.heat;
        let low_end = self.low_end;
        *self = Self::new(auto, level);
        self.phone = phone;
        self.browser = browser;
        self.software = software;
        self.heat = heat;
        self.low_end = low_end;
        if weak {
            self.weak_card();
        }
        if software && auto {
            self.level = 1;
            self.ceiling = 1;
        }
        if (phone || low_end) && auto {
            self.ceiling = self.top().max(self.level);
        }
        self.target = target;
        self.average = average;
        self.busy = busy;
    }

    /// The frame rate automatic aims for: on a phone the screen's, at most 60.
    pub fn set_target(&mut self, fps: f32) {
        self.target = fps.clamp(24.0, if self.phone || self.weak { 60.0 } else { COMPUTER_FPS });
    }

    /// How long the busiest of the processor's threads and the graphics card
    /// works on a frame, in seconds. While frames wait for the screen they all
    /// take equally long, so only this tells whether a higher level would fit.
    /// 0 when that isn't known.
    pub fn set_busy(&mut self, seconds: f32) {
        self.busy = seconds;
    }

    /// Counts one frame of `dt` seconds; returns whether the level changed.
    pub fn frame(&mut self, dt: f32) -> bool {
        if !self.auto {
            return false;
        }
        let dt = dt.clamp(0.0, 0.5);
        if self.settle > 0.0 {
            self.settle -= dt;
            return false;
        }
        let goal = 1.0 / self.target;
        let wait = if self.browser { 1.0 } else { 2.0 };
        self.average += (dt.min(goal * 4.0) - self.average) * 0.05;
        self.since_drop += dt;
        if let Some(t) = &mut self.since_climb {
            *t += dt;
        }
        self.slow_for = if self.average > goal * 1.15 { self.slow_for + dt } else { 0.0 };
        self.fast_for = if self.average < goal * 1.04 { self.fast_for + dt } else { 0.0 };
        if self.since_climb.is_some_and(|t| t > 60.0) {
            self.retry = Self::RETRY;
            self.since_climb = None;
        }
        if self.slow_for > wait && !self.phone {
            self.since_drop = 0.0;
        }
        if self.since_drop > self.retry && self.ceiling < self.top() {
            self.ceiling += 1;
            self.since_drop = 0.0;
        }
        if self.slow_for > 2.0
            && self.phone
            && self.level <= Self::LOOK_AT
            && let Some(look) = self.look.filter(|&l| l > Self::LOOK_FLOOR)
        {
            self.look = Some(look - 1);
            self.hold(Self::SETTLE);
            return true;
        }
        if self.phone {
            if let Some(t) = &mut self.since_squeeze {
                *t += dt;
            }
            if let Some(t) = &mut self.since_half {
                *t += dt;
            }
            if let Some(t) = &mut self.half {
                *t += dt;
                if *t > self.half_retry {
                    self.half = None;
                    self.since_half = Some(0.0);
                    self.hold(Self::SETTLE);
                    return false;
                }
            }
            if self.squeeze < self.squeeze_floor() {
                self.squeeze = self.squeeze_floor();
            }
            let cap = Self::HEAT_TOP[usize::from(self.heat)];
            if self.level > cap {
                self.drop_to(cap);
                return true;
            }
            let last = Self::SQUEEZE.len() - 1;
            if self.slow_for > 1.0 && self.squeeze < last {
                self.squeeze += 1;
                if self.since_squeeze.is_some_and(|t| t < 15.0) {
                    self.squeeze_wait = (self.squeeze_wait * 2.0).min(Self::RETRY);
                }
                self.since_squeeze = None;
                self.slow_for = 0.0;
                self.fast_for = 0.0;
                return false;
            }
            if self.slow_for > 3.0 && self.level == 1 && self.half.is_none() {
                self.half_retry = match self.since_half {
                    Some(t) if t < 30.0 => (self.half_retry * 2.0).min(Self::RETRY_MAX),
                    _ => Self::RETRY,
                };
                self.half = Some(0.0);
                self.hold(Self::SETTLE);
                return false;
            }
            if self.half.is_some() {
                return false;
            }
            if self.fast_for > self.squeeze_wait && self.squeeze > self.squeeze_floor() {
                self.squeeze -= 1;
                self.since_squeeze = Some(0.0);
                self.fast_for = 0.0;
                return false;
            }
            if self.since_squeeze.is_some_and(|t| t > 60.0) {
                self.squeeze_wait = Self::SQUEEZE_WAIT;
                self.since_squeeze = None;
            }
        }
        if self.slow_for > wait && self.level > self.floor() {
            let step = self.step(goal);
            if self.since_climb.is_some_and(|t| t < 30.0) {
                self.retry = (self.retry * 2.0).min(Self::RETRY_MAX);
            }
            if self.phone {
                let drawn = self.density();
                self.level = self.level.saturating_sub(step).max(1);
                let base = self.density_at(self.level);
                self.squeeze = Self::SQUEEZE
                    .iter()
                    .position(|s| base * s <= drawn + 0.01)
                    .unwrap_or(Self::SQUEEZE.len() - 1)
                    .max(self.squeeze_floor());
                // The costliest effects go with the first drop, not one by
                // one after everything else.
                if self.level <= Self::LOOK_PLAIN {
                    self.look = self.look.map(|l| l.min(Self::LOOK_PLAIN));
                }
            } else {
                let drawn = self.level.min(self.look());
                self.level = drawn.saturating_sub(step).clamp(self.floor(), Self::LOOK_PLAIN);
                let lowest = if self.weak { Self::WEAK_LOOK } else { Self::LOOK_FLOOR };
                self.look = Some(self.level.max(lowest));
            }
            self.ceiling = self.level;
            self.since_drop = 0.0;
            self.since_climb = None;
            self.hold(Self::SETTLE);
            return true;
        }
        if self.fast_for > 8.0
            && self.level < self.ceiling
            && self.busy < goal * Self::ROOM
            && (!self.phone || self.squeeze <= self.squeeze_floor())
        {
            self.level += 1;
            // Fast after all: a slow card gets the look others start with.
            if self.weak && self.level == 6 {
                self.look = self.look.map(|l| l.max(6));
            }
            self.since_climb = Some(0.0);
            self.hold(Self::SETTLE);
            return true;
        }
        false
    }

    fn drop_to(&mut self, level: u8) {
        self.level = level;
        self.ceiling = self.ceiling.min(level);
        self.look = self.look.map(|l| l.min(level));
        self.since_drop = 0.0;
        self.since_climb = None;
        self.hold(Self::SETTLE);
    }

    pub fn start_at(&mut self, level: u8) {
        if self.auto && level < self.level {
            self.drop_to(level.max(self.floor()));
        }
    }

    pub fn at_floor(&self) -> bool {
        self.level <= self.floor()
    }

    pub fn weak(&self) -> bool {
        self.weak
    }

    pub fn lowest_density(&self) -> f32 {
        if (self.phone || self.browser) && !self.software { Self::LOWEST_DENSITY } else { 0.0 }
    }

    const LOWEST_DENSITY: f32 = 0.7;

    /// The lowest level automatic drops to.
    fn floor(&self) -> u8 {
        if self.phone || self.weak || self.browser { 1 } else { Self::LOOK_FLOOR }
    }

    /// Automatic on a slow card is as low as it goes and frames are still
    /// slower than the screen.
    pub fn cannot_keep_up(&self) -> bool {
        self.auto && self.weak && !self.phone && self.level <= self.floor() && self.slow_for > 2.0
    }

    /// How many levels to drop at once, by how slow frames are.
    fn step(&self, goal: f32) -> u8 {
        match self.average / goal {
            r if r > 2.5 => 3,
            r if r > 1.6 => 2,
            _ => 1,
        }
    }

    fn index(&self) -> usize {
        usize::from(self.look().clamp(1, Self::MAX) - 1)
    }

    /// Whether the sun casts shadows.
    pub fn shadows(&self) -> bool {
        self.look() >= 5
    }

    /// Shadow cascades, and the size of each one's map.
    pub fn shadow_detail(&self) -> (usize, usize) {
        if self.phone {
            return if self.look() >= 8 { (2, 2048) } else { (1, 1024) };
        }
        if self.lean_shadows() {
            return (
                1,
                match self.look() {
                    0..=5 => 1024,
                    6 | 7 => 2048,
                    _ => 4096,
                },
            );
        }
        match self.look() {
            0..=4 => (1, 1024),
            5..=7 => (2, 2048),
            8 | 9 => (3, 2048),
            _ => (3, 4096),
        }
    }

    fn lean_shadows(&self) -> bool {
        WEBGL || (WEB || self.spare()) && self.look() < 8
    }

    /// Whether characters show a round shadow under them instead of casting
    /// one into the shadow map.
    pub fn blob_shadows(&self) -> bool {
        !self.phone && (WEB || self.spare()) && self.look() <= 6
    }

    /// Whether this is a phone or tablet (see [`GraphicsQuality::phone`]).
    pub fn is_phone(&self) -> bool {
        self.phone
    }

    pub fn lean(&self) -> bool {
        self.phone || self.spare()
    }

    fn spare(&self) -> bool {
        self.browser || self.weak
    }

    /// How shadow edges are softened. A phone or tablet takes one blended
    /// look at the shadow map for each pixel instead of nine below level
    /// 8: shadow edges are a little harder, and the 3D view much cheaper.
    /// A computer takes four below level 7 (our bevy_pbr draws those for
    /// `Temporal`), and one in a browser or on a slow card below level 8.
    pub fn shadow_filter(&self) -> bevy::light::ShadowFilteringMethod {
        use bevy::light::ShadowFilteringMethod as Filter;
        match (self.phone, self.look()) {
            (true, 0..=7) => Filter::Hardware2x2,
            (false, 0..=7) if WEB || self.spare() => Filter::Hardware2x2,
            (false, 0..=6) => Filter::Temporal,
            _ => Filter::Gaussian,
        }
    }

    /// Whether shadow edges can be spread as wide as ShadowSoftness asks.
    pub fn soft_edges(&self) -> bool {
        !self.phone && self.look() >= if WEB || self.spare() { 8 } else { 7 }
    }

    /// How far the sun's shadows reach, in studs. A phone or tablet draws
    /// every part again into its one shadow map, so it keeps that to the
    /// parts near the player, where shadows show most.
    pub fn shadow_distance(&self) -> f32 {
        let far = self.view_distance().min(800.0);
        if self.lean_shadows() && !self.phone {
            return far.min(match self.look() {
                0..=5 => 100.0,
                6 | 7 => 150.0,
                _ => 300.0,
            });
        }
        match (self.phone, self.look()) {
            (true, 0..=5) => far.min(120.0),
            (true, 6 | 7) => far.min(160.0),
            (true, 8 | 9) => far.min(300.0),
            (false, 0..=6) => far.min(250.0),
            (false, 7) => far.min(600.0),
            _ => far,
        }
    }

    /// Casters smaller than this many texels of a shadow map are left out of it.
    pub fn smallest_caster(&self) -> f32 {
        match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=7) => 2.0,
            (false, true, 0..=5) => 1.5,
            (false, true, 6 | 7) => 1.0,
            _ => 0.0,
        }
    }

    pub fn light_shadows(&self) -> usize {
        if self.phone || WEBGL {
            return 0;
        }
        match self.look() {
            0..=7 => 0,
            8 | 9 => 2,
            _ => 4,
        }
    }

    pub fn light_shadow_size(&self) -> usize {
        if self.look() >= 10 { 1024 } else { 512 }
    }

    /// Whether shiny parts reflect the sky. A phone or tablet below level 5
    /// leaves it out.
    pub fn sky_reflections(&self) -> bool {
        !self.phone || self.look() >= 5
    }

    /// How soon small parts stop being drawn while playing, as a share of
    /// the usual distance: a phone or tablet at the lower levels leaves
    /// them out sooner, where they are only a few pixels anyway.
    pub fn small_part_reach(&self) -> f32 {
        match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=3) => 0.5,
            (true, _, 4..=6) => 0.7,
            (false, true, 0..=3) => 0.7,
            (false, true, 4..=6) => 0.85,
            _ => 1.0,
        }
    }

    /// How many pixels a rough copy may be out (see [`detail_scale`]): more
    /// on a phone or tablet below level 8.
    pub fn detail_pixels(&self) -> f32 {
        match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=7) => 1.6,
            (false, true, 0..=7) => 1.3,
            _ => 1.0,
        }
    }

    /// Whether edges are smoothed: on a computer at every level, in a
    /// browser from level 2.
    pub fn smoothing(&self) -> bool {
        !self.phone && (!self.browser || self.look() >= 2) || self.look() >= 8
    }

    fn look(&self) -> u8 {
        self.look.unwrap_or(self.level)
    }

    /// Whether edges are smoothed with MSAA, which draws each pixel four
    /// times; otherwise they are smoothed after drawing (SMAA or FXAA).
    pub fn msaa(&self) -> bool {
        self.look() >= 8 && !self.browser && !self.ambient_occlusion() && !cfg!(target_os = "android")
    }

    pub fn smaa(&self) -> bool {
        self.smoothing() && !self.msaa() && !self.phone && !self.browser && !WEB && self.look() >= 6
    }

    pub fn upscaled(&self) -> bool {
        self.upscaled
    }

    pub fn set_upscaled(&mut self, upscaled: bool) {
        self.upscaled = upscaled;
    }

    pub fn sharpen(&self) -> bool {
        self.upscaled && !WEBGL
    }

    pub fn temporal(&self) -> bool {
        self.phone && self.upscaled && !self.low_end && !self.msaa() && !WEB
    }

    /// Whether creases and corners are shaded (SSAO), which needs MSAA off.
    pub fn ambient_occlusion(&self) -> bool {
        cfg!(not(target_arch = "wasm32")) && !self.phone && self.look() >= 9
    }

    pub fn sorted_glass(&self) -> bool {
        false
    }

    pub fn bloom(&self) -> bool {
        self.look() >= if self.phone { 8 } else { 6 }
    }

    pub fn neon_bloom(&self) -> bool {
        self.look() >= if self.phone { 8 } else { 4 }
    }

    pub fn small_colours(&self) -> bool {
        self.phone || (self.weak || self.browser) && self.look() <= Self::LOOK_PLAIN
    }

    /// Whether sun rays and depth of field are drawn.
    pub fn screen_effects(&self) -> bool {
        !self.phone || self.look() >= 8
    }

    /// Whether clouds are drawn: on a phone or tablet from level 5.
    pub fn clouds(&self) -> bool {
        !self.software && (!self.phone || self.look() >= 5)
    }

    /// How many point and spot lights are drawn (the nearest ones).
    pub fn lights(&self) -> usize {
        // WebGL 2 holds at most 204 lights and drops the rest in the order
        // they were made, not by distance: as lights came and went the
        // dropped ones changed, and lamps blinked. Keep well under it.
        let most = Self::LIGHTS[self.index()];
        if WEBGL {
            most.min(WEB_LIGHTS)
        } else if self.phone && self.look() < 8 {
            most.min(Self::PHONE_LIGHTS)
        } else if self.weak && self.look() < 8 {
            most.min(Self::PHONE_LIGHTS * 2)
        } else {
            most
        }
    }

    /// How many of the particles emitters ask for are sent out.
    pub fn particles(&self) -> f32 {
        Self::PARTICLES[usize::from(self.level.clamp(1, Self::MAX) - 1)]
    }

    /// Most particles in the air at once across all emitters, on a phone or tablet.
    pub fn particle_budget(&self) -> Option<usize> {
        let most = Self::PHONE_PARTICLES[self.index()];
        if self.phone { Some(most) } else { self.spare().then_some(most * 2) }
    }

    /// Most particles one emitter keeps in the air at once.
    pub fn particles_each(&self) -> usize {
        match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=7) => 200,
            (false, true, 0..=7) => 300,
            _ => 400,
        }
    }

    /// How far away emitters still send out particles, in studs.
    pub fn particle_reach(&self) -> f32 {
        (self.view_distance() * 0.5).min(if self.phone { 300.0 } else { 500.0 })
    }

    pub fn merge_lamps_from(&self) -> Option<f32> {
        match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=7) => Some(48.0),
            (true, _, _) | (false, true, 0..=7) => Some(80.0),
            (false, true, _) => Some(160.0),
            _ => None,
        }
    }

    /// How far past its range a light is still drawn, in studs.
    pub fn light_reach(&self) -> f32 {
        let most = match (self.phone, self.spare(), self.look()) {
            (true, _, 0..=7) => 160.0,
            (true, _, _) => 400.0,
            (false, true, 0..=7) => 300.0,
            _ => 800.0,
        };
        self.view_distance().min(most)
    }

    /// How far from the camera, in studs, terrain is drawn with cells
    /// twice as big across, and from how far four times (see
    /// `terrain_view.rs`), on the reference screen (see [`detail_scale`]).
    pub fn terrain_detail(&self) -> (f32, f32) {
        match self.look() {
            0..=7 => (512.0, 1024.0),
            _ => (768.0, 1536.0),
        }
    }

    /// How far away parts are still drawn, in studs.
    pub fn view_distance(&self) -> f32 {
        let table = match (self.phone, self.browser) {
            (true, _) => &Self::PHONE_VIEW_DISTANCE,
            (false, true) => &Self::BROWSER_VIEW_DISTANCE,
            _ => &Self::VIEW_DISTANCE,
        };
        table[self.index()]
    }

    pub fn far_detail(&self) -> (f32, f32) {
        match (self.phone, self.browser, self.look()) {
            (true, _, 0..=4) => (150.0, 350.0),
            (true, _, _) => (220.0, 500.0),
            (false, true, 0..=3) => (170.0, 420.0),
            (false, true, 4..=7) => (250.0, 620.0),
            (false, _, 0..=3) => (300.0, 700.0),
            (false, _, 4..=7) => (450.0, 1100.0),
            _ => (700.0, 1800.0),
        }
    }

    pub fn render_share(&self) -> f32 {
        if self.phone || !self.software && !self.browser {
            return 1.0;
        }
        match self.level {
            1 => 0.5,
            2 => 0.65,
            3 => 0.8,
            _ => 1.0,
        }
    }

    /// On a phone, tablet or in a browser, how many pixels the 3D view draws
    /// for each point of the screen (menus and text stay at the screen's
    /// own). A phone's screen packs in three or more; the 3D view looks much
    /// the same at far fewer, and each one it skips is time saved. A phone
    /// with slow frames draws down to 0.7 of that before dropping a level.
    /// `None` on a computer outside a browser: the 3D view draws every pixel.
    pub fn render_density(&self) -> Option<f32> {
        (self.phone || self.browser).then(|| self.density())
    }

    fn density(&self) -> f32 {
        let squeeze = if self.phone { Self::SQUEEZE[self.squeeze] } else { 1.0 };
        self.density_at(self.level) * squeeze
    }

    fn density_at(&self, level: u8) -> f32 {
        match level {
            1 | 2 => 1.0,
            3 | 4 => 1.25,
            5 | 6 => 1.5,
            7 | 8 => 2.0,
            _ => 3.0,
        }
    }
}

/// Whether a graphics card is a slow one, by its name: a laptop's small
/// second chip (GeForce MX330) or an old entry-level card (GeForce GT 1030),
/// or graphics built into the processor (`integrated`). Apple's count as
/// built in, but are fast.
pub fn slow_card(name: &str, integrated: bool) -> bool {
    if integrated || built_in(name) {
        return !name.contains("Apple");
    }
    name.split_whitespace().any(|word| {
        word == "GT"
            || word.strip_prefix("MX").is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn built_in(name: &str) -> bool {
    let intel = name.contains("Intel") && !name.contains("Arc");
    intel && name.contains("Graphics")
        || ["Radeon(TM) Graphics", "Radeon Graphics", "Radeon Vega", "Mali", "PowerVR", "Adreno"]
            .iter()
            .any(|n| name.contains(n))
}

/// Built-in graphics too slow for shadows even when frames have room:
/// Intel HD Graphics before UHD and Iris, the UHD 600 and 605 of small
/// laptops, and phone chips in Chromebooks.
pub fn low_end_card(name: &str) -> bool {
    let intel = name.contains("Intel") && !name.contains("Arc");
    let number = name
        .split("UHD Graphics")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse::<u32>().ok());
    let adreno = name.split("Adreno").nth(1).map(|r| r.replace("(TM)", "")).and_then(|r| {
        r.trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .ok()
    });
    intel
        && (name.contains("HD Graphics") && !name.contains("UHD")
            || matches!(number, Some(600 | 605))
            || ["(GLK", "(APL", "(JSL", "(EHL", "(ADL-N", "(TWL"].iter().any(|n| name.contains(n)))
        || name.contains("Mali")
        || name.contains("PowerVR")
        || adreno.is_some_and(|n| n < 700)
}

pub fn low_end_adapter(vendor: &str, architecture: &str, chromebook: bool) -> bool {
    match vendor {
        "arm" | "img-tec" | "mediatek" => true,
        "qualcomm" => ["adreno-4", "adreno-5", "adreno-6"].iter().any(|a| architecture.starts_with(a)),
        "intel" => {
            matches!(architecture, "gen-7" | "gen-8")
                || chromebook && matches!(architecture, "gen-9" | "gen-11" | "")
        }
        _ => chromebook,
    }
}

pub fn low_end_phone(name: &str, memory: u64) -> bool {
    if memory > 0 && memory < 3_400_000_000 {
        return true;
    }
    let number =
        |rest: &str| rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok();
    name.contains("PowerVR")
        || name.contains("Mali-T")
        || name.split("Mali-G").nth(1).and_then(number).is_some_and(|n| matches!(n, 31 | 51 | 52 | 57))
        || name
            .split("Adreno")
            .nth(1)
            .map(|r| r.trim_start_matches(|c: char| !c.is_ascii_digit()))
            .and_then(number)
            .is_some_and(|n| n < 615)
}

fn ambient_occlusion() -> bevy::pbr::ScreenSpaceAmbientOcclusion {
    bevy::pbr::ScreenSpaceAmbientOcclusion {
        quality_level: bevy::pbr::ScreenSpaceAmbientOcclusionQualityLevel::Custom {
            slice_count: 2,
            samples_per_slice_side: 2,
        },
        radius: 0.5,
        ..default()
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn auto_quality(
    time: Res<Time>,
    step: Res<StepTime>,
    between: Res<crate::between::BetweenTime>,
    monitors: Query<&bevy::window::Monitor, With<bevy::window::PrimaryMonitor>>,
    mut quality: ResMut<GraphicsQuality>,
    mut shadow_map: ResMut<bevy::light::DirectionalLightShadowMap>,
    mut point_map: ResMut<bevy::light::PointLightShadowMap>,
    mut cameras: Query<(Entity, &mut Projection, &mut Msaa, &mut Camera3d), With<CameraRig>>,
    mut understudies: Query<
        (Entity, &mut Camera),
        (With<crate::rehearse::Understudy>, Without<crate::rehearse::LookingAround>),
    >,
    mut images: ResMut<Assets<Image>>,
    mut coming: ResMut<crate::rehearse::Rehearsing>,
    gpu: Option<(Res<bevy::render::renderer::RenderAdapter>, Res<bevy::render::renderer::RenderDevice>)>,
    mut sun: Query<&mut DirectionalLight, With<Sun>>,
    mut commands: Commands,
) {
    use crate::rehearse::Next;
    let cap = FPS_CAP.load(std::sync::atomic::Ordering::Relaxed);
    let paced = SCREEN_PACED.load(std::sync::atomic::Ordering::Relaxed);
    if !WEB && !quality.is_phone() && cap == 0 && !paced {
        quality.set_target(COMPUTER_FPS);
    } else if let Some(hz) = monitors.iter().next().and_then(|m| m.refresh_rate_millihertz) {
        let fps = hz as f32 / 1000.0;
        quality.set_target(if cap > 0 { fps.min(cap as f32) } else { fps });
    }
    let busy = view_hidden()
        || LOADING_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
        || MENU_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
        || VIEW_FILLING.load(std::sync::atomic::Ordering::Relaxed);
    // In the middle of play the shaders of a new look are made first, unseen.
    let rehearsed = quality.auto && quality.applied.is_some() && !busy && !WEB && cameras.iter().len() == 1;
    let mut next = None;
    if let Some((to, rehearsal)) = coming.0.as_mut() {
        let step = rehearsal.next(time.delta_secs(), crate::rehearse::coming());
        for (understudy, mut camera) in &mut understudies {
            if step == Next::Draw && rehearsed {
                camera.is_active = true;
            } else if step != Next::Wait || !rehearsed {
                commands.entity(understudy).despawn();
            }
        }
        if step == Next::Change && rehearsed {
            to.target = quality.target;
            to.upscaled = quality.upscaled;
            *quality = to.clone();
        }
        if step == Next::Change || !rehearsed {
            coming.0 = None;
        }
        quality.hold(GraphicsQuality::SETTLE);
    } else if busy {
        quality.hold(GraphicsQuality::SETTLE);
    } else {
        let was = quality.clone();
        quality.frame(between.0.unwrap_or(time.delta_secs() - step.0).max(0.0));
        if rehearsed && quality.look() != was.look() {
            next = Some(quality.clone());
            *quality = was;
            quality.hold(GraphicsQuality::SETTLE);
        }
    }
    if !quality.auto || quality.look.is_none() {
        quality.look = Some(quality.level);
    }
    let rehearse = next.is_some();
    let mut shown = next.unwrap_or_else(|| quality.clone());
    let (look, upscaled) = (shown.look(), shown.upscaled);
    if quality.applied == Some((look, upscaled)) {
        return;
    }
    if !rehearse {
        shown.applied = Some((look, upscaled));
        *quality = shown.clone();
        LOOK_CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let quality = &shown;
    let oit = quality.sorted_glass()
        && gpu.is_some_and(|(adapter, device)| {
            bevy::core_pipeline::oit::resolve::is_oit_supported(&adapter, &device, false)
        });
    let msaa = if quality.msaa() && !oit { Msaa::Sample4 } else { Msaa::Off };
    let smaa = quality.smaa() || (oit && quality.msaa());
    let temporal = quality.temporal();
    let finish = crate::finish::Finish {
        smooth: quality.smoothing() && !quality.msaa() && !smaa && !temporal,
        sharpness: match quality.sharpen() {
            _ if temporal => 0,
            false if quality.msaa() || !quality.smoothing() || WEB => 0,
            false => 25,
            true => 40,
        },
        denoise: quality.sharpen() && !temporal,
    };
    for (id, mut projection, mut samples, mut camera) in &mut cameras {
        let mut entity = if rehearse {
            let understudy = crate::rehearse::understudy(&mut commands, id, &mut images);
            commands.entity(understudy)
        } else {
            if let Projection::Perspective(p) = &mut *projection {
                p.far = lens_reach(quality.view_distance(), p.fov);
            }
            commands.entity(id)
        };
        entity.insert((quality.shadow_filter(), finish));
        if quality.small_colours() {
            entity.insert(bevy::render::camera::SmallHdr);
        } else {
            entity.remove::<bevy::render::camera::SmallHdr>();
        }
        if quality.ambient_occlusion() {
            entity.insert(ambient_occlusion());
        } else {
            entity.remove::<(bevy::pbr::ScreenSpaceAmbientOcclusion, bevy::core_pipeline::prepass::NormalPrepass)>();
        }
        if quality.ambient_occlusion() && !oit {
            entity.insert(bevy::core_pipeline::core_3d::NoDepthCopy);
        } else {
            entity.remove::<bevy::core_pipeline::core_3d::NoDepthCopy>();
        }
        if !quality.ambient_occlusion() {
            entity.remove::<bevy::core_pipeline::prepass::DepthPrepass>();
        }
        let read = bevy::render::render_resource::TextureUsages::TEXTURE_BINDING.bits();
        if (oit || temporal) && camera.depth_texture_usages.0 & read == 0 {
            let mut lens = camera.clone();
            lens.depth_texture_usages.0 |= read;
            if rehearse {
                entity.insert(lens);
            } else {
                *camera = lens;
            }
        }
        if temporal {
            entity.insert(bevy::render::camera::TemporalJitter::default());
        } else {
            entity.remove::<bevy::render::camera::TemporalJitter>();
        }
        if oit {
            entity.insert(bevy::core_pipeline::oit::OrderIndependentTransparencySettings {
                fragments_per_pixel_average: 3.0,
                ..default()
            });
            if rehearse {
                entity.insert(msaa);
            } else {
                samples.set_if_neq(msaa);
            }
        } else {
            entity.remove::<bevy::core_pipeline::oit::OrderIndependentTransparencySettings>();
            if *samples != msaa {
                entity.insert(msaa);
            }
        }
        if smaa {
            entity.insert(bevy::anti_alias::smaa::Smaa::default());
        } else {
            entity.remove::<bevy::anti_alias::smaa::Smaa>();
        }
    }
    if rehearse {
        coming.0 = Some((shown, default()));
        return;
    }
    let (_, size) = quality.shadow_detail();
    if shadow_map.size != size {
        shadow_map.size = size;
    }
    if point_map.size != quality.light_shadow_size() {
        point_map.size = quality.light_shadow_size();
    }
    for mut light in &mut sun {
        light.shadow_maps_enabled = quality.shadows();
    }
}

#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub struct FogEnd(pub f32);

impl Default for FogEnd {
    fn default() -> Self {
        FogEnd(f32::INFINITY)
    }
}

fn shadow_reach(quality: &GraphicsQuality, fog: f32) -> f32 {
    quality.shadow_distance().min(fog).max(60.0)
}

fn fit_shadows(
    quality: Res<GraphicsQuality>,
    fog: Res<FogEnd>,
    mut sun: Query<&mut bevy::light::CascadeShadowConfig, With<Sun>>,
) {
    let (cascades, _) = quality.shadow_detail();
    let config = bevy::light::CascadeShadowConfigBuilder {
        num_cascades: cascades.min(bevy::pbr::MAX_CASCADES_PER_LIGHT),
        first_cascade_far_bound: 50.0,
        maximum_distance: shadow_reach(&quality, fog.0),
        ..default()
    }
    .build();
    for mut now in &mut sun {
        if now.bounds != config.bounds {
            *now = config.clone();
        }
    }
}

/// How the sky and the light look at one time of day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DayLight {
    /// Where the main light shines from: the sun by day, the moon by night.
    pub light_dir: Vec3,
    pub illuminance: f32,
    pub light_colour: Color,
    /// The sky straight up and at the horizon.
    pub zenith: Color,
    pub horizon: Color,
    /// The sunrise or sunset glow on the horizon towards the sun (0 to 1).
    pub glow: f32,
    /// 1 in full daylight, 0 in full night.
    pub daylight: f32,
    pub sun: Vec3,
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

const LATITUDE: f32 = 41.733;
const EARTH_TILT: f32 = 23.5;

/// Which way the sun is at a time of day (hours, 0 to 24): up at 6,
/// highest at noon, down at 18, leaning over by the latitude (degrees).
/// The moon is always opposite.
pub fn sun_direction(clock: f32, latitude: f32) -> Vec3 {
    let angle = (clock - 6.0) / 12.0 * std::f32::consts::PI;
    let (lean, reach) = (latitude - EARTH_TILT).to_radians().sin_cos();
    Vec3::new(angle.cos() * reach, angle.sin() * reach, lean)
}

/// The night sky straight up: a deep navy, never pure black.
const NIGHT_ZENITH: Vec3 = Vec3::new(0.02, 0.035, 0.1);
/// The night horizon: a little lighter and bluer, as if lit by far towns.
const NIGHT_HORIZON: Vec3 = Vec3::new(0.1, 0.15, 0.28);
/// Moonlight: a cool white. Only a hint of blue: games colour their own
/// nights (Ambient, colour corrections), and a strong blue here on top of
/// theirs turned every colour navy or grey.
pub(crate) const MOONLIGHT: Vec3 = Vec3::new(0.9, 0.94, 1.0);
/// How bright the full moon lights the world, against the sun's 10,000:
/// enough to see everything by, still clearly night.
const MOON_LUX: f32 = 1600.0;

/// How the sky and the light look at a time of day (hours, 0 to 24) and
/// brightness (Lighting.Brightness).
pub fn sky_at(clock: f32, brightness: f32) -> DayLight {
    sky_under(sun_direction(clock, LATITUDE), brightness)
}

pub fn sky_now(tree: &InstanceTree) -> DayLight {
    let lighting = tree.service(ClassKind::Lighting);
    let read = |p| lighting.and_then(|l| tree.get_number(l, p)).map(|n| n as f32);
    let latitude = match lighting.map(|l| tree.get_extra(l, "GeographicLatitude")) {
        Some(Ok(Some(playlibre_instance::PropertyValue::Number(n)))) => n as f32,
        _ => LATITUDE,
    };
    let sun = sun_direction(read(Property::ClockTime).unwrap_or(14.0), latitude);
    sky_under(sun, read(Property::Brightness).unwrap_or(2.0))
}

fn sky_under(sun: Vec3, brightness: f32) -> DayLight {
    let height = sun.y;
    // How far into the day: the sky brightens from a little before sunrise
    // and is fully bright once the sun is a quarter of the way up.
    let daylight = smoothstep(-0.12, 0.3, height);
    // Sunrise and sunset glow, strongest with the sun on the horizon.
    let dusk = (1.0 - (height + 0.02).abs() * 5.0).clamp(0.0, 1.0);
    let noon_zenith = Vec3::new(0.36, 0.6, 0.95);
    let noon_horizon = Vec3::new(0.68, 0.82, 0.96);
    let dusk_zenith = Vec3::new(0.16, 0.2, 0.42);
    let dusk_horizon = Vec3::new(0.55, 0.45, 0.5);
    let zenith = NIGHT_ZENITH.lerp(noon_zenith, daylight).lerp(dusk_zenith, dusk * 0.5);
    let horizon = NIGHT_HORIZON.lerp(noon_horizon, daylight).lerp(dusk_horizon, dusk * 0.4);
    let scale = (brightness / 2.0).clamp(0.0, 3.0);
    // The sun fades out as it sets and the moon fades in as it rises, so
    // the light swaps from one to the other while both are dark.
    let sun_up = smoothstep(-0.02, 0.25, height);
    let moon_up = smoothstep(-0.02, 0.25, -height);
    let white = Vec3::new(1.0, 0.95, 0.86);
    let sunset = Vec3::new(1.0, 0.55, 0.3);
    // Whichever is brighter lights the world; they swap while both are faint.
    let (light_dir, illuminance, colour) = if 10_000.0 * sun_up >= MOON_LUX * moon_up {
        (sun, 10_000.0 * sun_up, white.lerp(sunset, dusk))
    } else {
        (-sun, MOON_LUX * moon_up, MOONLIGHT)
    };
    let rgb = |v: Vec3| Color::srgb(v.x, v.y, v.z);
    DayLight {
        light_dir,
        illuminance: illuminance * scale,
        light_colour: rgb(colour),
        zenith: rgb(zenith),
        horizon: rgb(horizon),
        glow: dusk,
        daylight,
        sun,
    }
}

const SUN_STEP: f32 = 0.0087;

/// A light's colour with Lighting's ColorShift added to it.
fn shifted(c: Color, shift: Vec3) -> Color {
    if shift == Vec3::ZERO {
        return c;
    }
    let s = c.to_srgba();
    Color::srgb((s.red + shift.x).min(1.0), (s.green + shift.y).min(1.0), (s.blue + shift.z).min(1.0))
}

fn sky_reflection(
    images: &mut Assets<Image>,
    look: &DayLight,
    intensity: f32,
) -> bevy::light::EnvironmentMapLight {
    let top = look.zenith.to_linear();
    let mid = look.horizon.to_linear();
    // The ground darkens with the sky, so shiny parts don't reflect a
    // bright floor at night.
    let ground = LinearRgba::rgb(0.18, 0.17, 0.16) * (0.15 + 0.85 * look.daylight);
    let gradient = bevy::light::EnvironmentMapLight::hemispherical_gradient(images, top, mid, ground);
    let dark = bevy::light::EnvironmentMapLight::solid_color(images, Color::BLACK);
    bevy::light::EnvironmentMapLight { diffuse_map: dark.diffuse_map, ..gradient }.with_intensity(intensity)
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn update_lighting(
    engine: NonSend<EngineState>,
    mut sun: Query<
        (&mut DirectionalLight, &mut Transform, &mut bevy::light::SunDisk),
        (With<Sun>, Without<SkyFill>),
    >,
    mut fill: Query<&mut DirectionalLight, (With<SkyFill>, Without<Sun>)>,
    mut clear: ResMut<ClearColor>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut fogs: Query<&mut bevy::pbr::DistanceFog>,
    mut cameras: Query<(Entity, Option<&mut bevy::light::EnvironmentMapLight>), With<CameraRig>>,
    lenses: Query<(&Projection, &Transform), (With<CameraRig>, Without<Sun>)>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
    mut reflected: Local<Reflection>,
    quality: Option<Res<GraphicsQuality>>,
    mut hidden: ResMut<FogEnd>,
) {
    let (shadows, shift_top, shift_bottom, specular, sky_share, softness) = {
        let tree = engine.tree.borrow();
        let lighting = tree.service(ClassKind::Lighting);
        let extra = |name: &str| lighting.and_then(|l| tree.get_extra(l, name).ok().flatten());
        let shift = |name: &str| match extra(name) {
            Some(playlibre_instance::PropertyValue::Color3(c)) => Vec3::new(c.r, c.g, c.b),
            _ => Vec3::ZERO,
        };
        let number = |name: &str| match extra(name) {
            Some(playlibre_instance::PropertyValue::Number(n)) => Some(n as f32),
            _ => None,
        };
        (
            !matches!(extra("GlobalShadows"), Some(playlibre_instance::PropertyValue::Bool(false))),
            shift("ColorShift_Top"),
            shift("ColorShift_Bottom"),
            number("EnvironmentSpecularScale").unwrap_or(1.0).clamp(0.0, 1.0),
            number("EnvironmentDiffuseScale").unwrap_or(0.0).clamp(0.0, 1.0),
            number("ShadowSoftness").unwrap_or(USUAL_SOFTNESS),
        )
    };
    let (look, tint, exposure, fog, haze, streaming) = {
        let tree = engine.tree.borrow();
        let lighting = tree.service(ClassKind::Lighting);
        let atmosphere =
            lighting.and_then(|l| tree.find_first_child_of_class(l, ClassKind::Atmosphere).ok().flatten());
        let read = |p| lighting.and_then(|l| tree.get_number(l, p)).map(|n| n as f32);
        let colour = |p| lighting.and_then(|l| tree.get_color(l, p));
        (
            sky_now(&tree),
            // Ambient lights everywhere at any hour; OutdoorAmbient lights the
            // outdoors and dims at night (see `night_ambient`).
            (
                colour(Property::Ambient).unwrap_or(playlibre_instance::Color3::new(0.5, 0.5, 0.5)),
                match lighting.map(|l| tree.get_extra(l, "OutdoorAmbient")) {
                    Some(Ok(Some(playlibre_instance::PropertyValue::Color3(o)))) => Some(o),
                    _ => None,
                },
            ),
            match lighting.map(|l| tree.get_extra(l, "ExposureCompensation")) {
                Some(Ok(Some(playlibre_instance::PropertyValue::Number(e)))) => e.clamp(-3.0, 3.0) as f32,
                _ => 0.0,
            },
            (
                colour(Property::FogColor).unwrap_or(playlibre_instance::Color3::new(0.75, 0.75, 0.75)),
                read(Property::FogStart).unwrap_or(0.0),
                read(Property::FogEnd).unwrap_or(100_000.0),
            ),
            atmosphere.map(|a| Air::of(&tree, a)),
            f32::INFINITY,
        )
    };
    let edge = lenses
        .iter()
        .filter_map(|(p, _)| match p {
            Projection::Perspective(p) => Some(p.far),
            _ => None,
        })
        .fold(streaming, f32::min);
    let (dir, sun_colour) = (look.light_dir, look.light_colour);
    let sky = haze.map_or(look.horizon, |air| air.over(look.horizon, look.daylight));
    // Exposure brightens (or darkens) everything, a stop at a time.
    let exposure = 2f32.powf(exposure) * SCENE_LIGHT;
    let illuminance = look.illuminance * exposure;
    let tint = with_sky(night_ambient(tint.0, tint.1, look.daylight), &look, sky_share);
    // The ambient colour lights every face the same, as in the reference
    // platform: a game that keeps Ambient bright has bright nights. 0.5 grey
    // is the normal amount; coloured ambient tints the shadows.
    let strongest = tint.r.max(tint.g).max(tint.b);
    let ambient_total = 400.0 * strongest * 5.0 * exposure;
    let ambient_brightness = ambient_total * (1.0 - SKY_FILL);
    let fill_lux = ambient_total * SKY_FILL * 2.0 * std::f32::consts::PI;
    // By day the sky's blue tints the shadows a hint. Only a hint, and none
    // at night: the ambient colour is the game's, and a stronger sky tint
    // made shaded sides grey-blue whatever colour they were.
    let sky_tint = look.zenith.to_srgba();
    let sky_top = sky_tint.red.max(sky_tint.green).max(sky_tint.blue).max(0.01);
    let shade = |s: f32| {
        let day = 0.88 + 0.12 * s / sky_top;
        day + (1.0 - day) * (1.0 - look.daylight)
    };
    let ambient_color = if strongest > 0.0 {
        Color::srgb(
            tint.r / strongest * shade(sky_tint.red),
            tint.g / strongest * shade(sky_tint.green),
            tint.b / strongest * shade(sky_tint.blue),
        )
    } else {
        Color::WHITE
    };
    let ambient_color = shifted(ambient_color, shift_bottom);
    let sun_colour = shifted(sun_colour, shift_top);
    if ambient.color != ambient_color {
        ambient.color = ambient_color;
    }
    let (fog_colour, fog_start, fog_end) = fog;
    let fog_end = fog_end.max(fog_start + 0.01);
    // An atmosphere in Lighting replaces the fog with haze that thickens
    // with distance.
    let horizon = haze.map_or(look.horizon, |air| air.over(look.horizon, look.daylight)).to_srgba();
    let glare = haze.map_or(0.0, |air| air.glow()) * look.daylight * 0.3;
    let misty = haze.is_some() || fog_end < edge;
    hidden.set_if_neq(FogEnd(if haze.is_none() && fog_end < edge { fog_end } else { f32::INFINITY }));
    let (fog_colour, falloff) = match haze {
        // The haze is lit by the sky: grey-white by day, a dim moonlit
        // grey at night (a bright haze at night washes the world out, a
        // black one hides everything far off).
        Some(air) => {
            // Looking away from the sun, the air takes on the Decay colour.
            let ahead = lenses.iter().next().map_or(Vec3::NEG_Z, |(_, eye)| *eye.forward());
            let colour = air.towards(ahead, look.sun).lit(look.daylight);
            // The farther Offset is up, the less of the sky far things take
            // on, so they stand out against it.
            let own = 0.5 + 0.5 * air.offset;
            let colour = playlibre_instance::Color3::new(
                horizon.red + (colour.r - horizon.red) * own,
                horizon.green + (colour.g - horizon.green) * own,
                horizon.blue + (colour.b - horizon.blue) * own,
            );
            let density = air.thickness();
            let falloff = if edge.is_finite() && density * edge < EDGE_HAZE {
                bevy::pbr::FogFalloff::ExponentialSquared { density: EDGE_HAZE.sqrt() / edge }
            } else {
                bevy::pbr::FogFalloff::Exponential { density }
            };
            (colour, falloff)
        }
        None if fog_end < edge => {
            (fog_colour, bevy::pbr::FogFalloff::Linear { start: fog_start, end: fog_end })
        }
        None => (
            playlibre_instance::Color3::new(horizon.red, horizon.green, horizon.blue),
            bevy::pbr::FogFalloff::Linear { start: edge * EDGE_FADE, end: edge },
        ),
    };
    let fog_colour = Color::srgb(fog_colour.r, fog_colour.g, fog_colour.b);
    let lit = illuminance * bevy::camera::Exposure::default().exposure();
    let glow = if misty && lit > 0.001 { crate::sky::haze(look.daylight) / lit } else { 0.0 };
    // Glare makes the air glow more, and warmer.
    let warm = if glow + glare > 0.0 { glare / (glow + glare) } else { 0.0 };
    let glow = Color::srgb(1.0, 1.0 - 0.05 * warm, 1.0 - 0.15 * warm).with_alpha(glow + glare);
    for mut f in &mut fogs {
        if f.directional_light_color != glow {
            f.directional_light_color = glow;
            f.directional_light_exponent = crate::sky::HAZE_TIGHTNESS;
        }
        let changed = match (&f.falloff, &falloff) {
            (
                bevy::pbr::FogFalloff::Linear { start, end },
                bevy::pbr::FogFalloff::Linear { start: s, end: e },
            ) => start != s || end != e,
            (
                bevy::pbr::FogFalloff::Exponential { density },
                bevy::pbr::FogFalloff::Exponential { density: d },
            ) => density != d,
            (
                bevy::pbr::FogFalloff::ExponentialSquared { density },
                bevy::pbr::FogFalloff::ExponentialSquared { density: d },
            ) => density != d,
            _ => true,
        };
        if changed {
            f.falloff = falloff.clone();
        }
        if f.color != fog_colour {
            f.color = fog_colour;
        }
    }
    let shadows = shadows && quality.as_ref().is_none_or(|q| q.shadows());
    let edge = if quality.as_ref().is_some_and(|q| q.soft_edges()) { shadow_edge(softness) } else { 0.0 };
    for (mut light, mut transform, mut disk) in &mut sun {
        if disk.angular_size != edge {
            disk.angular_size = edge;
        }
        if light.shadow_maps_enabled != shadows {
            light.shadow_maps_enabled = shadows;
        }
        if (light.illuminance - illuminance).abs() > 0.5 {
            light.illuminance = illuminance;
        }
        if light.color != sun_colour {
            light.color = sun_colour;
        }
        let wanted = Transform::from_translation(dir * 30.0).looking_at(Vec3::ZERO, Vec3::Y);
        if transform.rotation.angle_between(wanted.rotation) > SUN_STEP {
            *transform = wanted;
        }
    }
    let zenith = look.zenith.to_srgba();
    let top = zenith.red.max(zenith.green).max(zenith.blue).max(0.01);
    let blue = 0.3 * look.daylight;
    let fill_colour = shifted(
        Color::srgb(
            1.0 - blue + blue * zenith.red / top,
            1.0 - blue + blue * zenith.green / top,
            1.0 - blue + blue * zenith.blue / top,
        ),
        shift_bottom,
    );
    for mut light in &mut fill {
        if (light.illuminance - fill_lux).abs() > 0.5 {
            light.illuminance = fill_lux;
        }
        if light.color != fill_colour {
            light.color = fill_colour;
        }
    }
    if clear.0 != sky {
        clear.0 = sky;
    }
    if (ambient.brightness - ambient_brightness).abs() > 0.5 {
        ambient.brightness = ambient_brightness;
    }
    let dull = quality.as_ref().is_some_and(|q| !q.sky_reflections());
    if dull && !quality.as_ref().is_some_and(|q| q.is_phone()) {
        *reflected = Reflection::default();
        for (rig, map) in &cameras {
            if map.is_some() {
                commands.entity(rig).remove::<bevy::light::EnvironmentMapLight>();
            }
        }
        return;
    }
    let shine = if dull { 0.0 } else { ambient_total * 1.5 * specular };
    reflected.update(&mut images, &mut commands, &mut cameras, &look, shine);
}

/// The sky's shine on surfaces: an environment map remade when the sky's
/// colours change. A new map's pictures reach the graphics card a frame
/// after it is made, and a camera whose map isn't there yet draws with
/// none, so swapping straight away made the whole world flash darker for
/// a frame each time the day moved on (every few frames in a game with a
/// fast day). The new map waits a few frames beside the old one instead.
#[derive(Default)]
pub(crate) struct Reflection {
    /// The sky colours (straight up, at the horizon) and daylight of the
    /// newest map (shown or waiting).
    sky: Option<(Color, Color, f32)>,
    /// A map made but not shown yet, and frames left until it is.
    waiting: Option<(bevy::light::EnvironmentMapLight, u8)>,
}

impl Reflection {
    /// Frames a new map waits before it is shown.
    const SETTLE: u8 = 3;

    /// Whether two skies look the same (colours within one step of 255).
    fn alike(a: (Color, Color, f32), b: (Color, Color, f32)) -> bool {
        let close = |a: Color, b: Color| {
            let (a, b) = (a.to_srgba(), b.to_srgba());
            [a.red - b.red, a.green - b.green, a.blue - b.blue].iter().all(|d| d.abs() < 1.0 / 255.0)
        };
        close(a.0, b.0) && close(a.1, b.1) && (a.2 - b.2).abs() < 1.0 / 255.0
    }

    fn update(
        &mut self,
        images: &mut Assets<Image>,
        commands: &mut Commands,
        cameras: &mut Query<(Entity, Option<&mut bevy::light::EnvironmentMapLight>), With<CameraRig>>,
        look: &DayLight,
        shine: f32,
    ) {
        let sky = (look.zenith, look.horizon, look.daylight);
        if !self.sky.is_some_and(|old| Self::alike(old, sky)) {
            self.sky = Some(sky);
            self.waiting = Some((sky_reflection(images, look, shine), Self::SETTLE));
        }
        let Some((light, left)) = &mut self.waiting else {
            // Only the strength changed: no new pictures needed.
            for (_, map) in cameras.iter_mut() {
                if let Some(mut map) = map
                    && (map.intensity - shine).abs() > 0.5
                {
                    map.intensity = shine;
                }
            }
            return;
        };
        light.intensity = shine;
        *left = left.saturating_sub(1);
        let due = *left == 0;
        for (rig, map) in cameras.iter_mut() {
            // A camera with no map yet takes the new one at once: there is
            // nothing to keep showing meanwhile.
            if due || map.is_none() {
                commands.entity(rig).insert(light.clone());
            } else if let Some(mut map) = map
                && (map.intensity - shine).abs() > 0.5
            {
                map.intensity = shine;
            }
        }
        if due {
            self.waiting = None;
        }
    }
}

/// The ambient light at an hour: the brighter of Ambient (the same all day)
/// and OutdoorAmbient, which falls to under half at night, so a game left
/// on the default outdoor light gets dark, moonlit nights while one that
/// raises Ambient keeps them bright.
pub fn night_ambient(
    ambient: playlibre_instance::Color3,
    outdoor: Option<playlibre_instance::Color3>,
    daylight: f32,
) -> playlibre_instance::Color3 {
    let top = |c: playlibre_instance::Color3| c.r.max(c.g).max(c.b);
    let k = NIGHT_OUTDOOR + (1.0 - NIGHT_OUTDOOR) * daylight;
    let dim = |c: playlibre_instance::Color3| playlibre_instance::Color3::new(c.r * k, c.g * k, c.b * k);
    match outdoor {
        Some(outdoor) if top(dim(outdoor)) > top(ambient) => dim(outdoor),
        Some(_) => ambient,
        // A place with only Ambient: it stands in for the outdoors too.
        None => dim(ambient),
    }
}

/// The ambient light with the sky's own added: EnvironmentDiffuseScale
/// (`share`, 0 to 1) says how much, and it follows the sky's colour through
/// the day.
pub fn with_sky(
    ambient: playlibre_instance::Color3,
    look: &DayLight,
    share: f32,
) -> playlibre_instance::Color3 {
    if share <= 0.0 {
        return ambient;
    }
    let rgb = |c: Color| c.to_srgba().to_vec3();
    let sky = (rgb(look.zenith) + rgb(look.horizon)) / 2.0;
    // Half of what reaches a surface has bounced off the ground first, which
    // takes the blue out of it.
    let grey = Vec3::splat(sky.dot(Vec3::new(0.2126, 0.7152, 0.0722)));
    let add = sky.lerp(grey, 0.5) * SKY_AMBIENT * share;
    playlibre_instance::Color3::new(ambient.r + add.x, ambient.g + add.y, ambient.b + add.z)
}

/// The most ambient light the sky adds, where 0.5 is a place's usual ambient.
const SKY_AMBIENT: f32 = 0.4;

/// ShadowSoftness when a place doesn't say.
const USUAL_SOFTNESS: f32 = 0.2;

/// How far a shadow's edge is spread, in studs, for a ShadowSoftness. Up to
/// the usual 0.2 it is 0, for the usual filter; near 0 it is below 0, for a
/// sharp edge.
pub fn shadow_edge(softness: f32) -> f32 {
    if softness <= 0.05 { -1.0 } else { (softness.min(1.0) - USUAL_SOFTNESS).max(0.0) * 1.25 }
}

const EDGE_FADE: f32 = 0.35;
const EDGE_HAZE: f32 = 3.5;

/// How strongly the sun and sky light the world: at full strength sunlit
/// parts came out about three times too bright and the tone mapping
/// washed every colour out.
const SCENE_LIGHT: f32 = 0.5;

const SKY_FILL: f32 = if WEBGL { 0.0 } else { 0.35 };

/// How much of the outdoor ambient is left at midnight.
const NIGHT_OUTDOOR: f32 = 0.55;

const NEON_GLOW: f32 = 3.0;

pub(crate) fn alpha_of(appearance: &PartAppearance) -> f32 {
    let most = match appearance.material {
        Material::Glass => 0.45,
        Material::ForceField => 0.5,
        _ => 1.0,
    };
    (1.0 - appearance.transparency).clamp(0.0, most)
}

pub(crate) fn material_for(appearance: &PartAppearance, textures: &MaterialTextures) -> StandardMaterial {
    let alpha = alpha_of(appearance);
    let mut material = StandardMaterial {
        base_color: appearance.color.with_alpha(alpha),
        alpha_mode: if alpha < 1.0 { AlphaMode::Blend } else { AlphaMode::Opaque },
        perceptual_roughness: 0.85,
        uv_transform: bevy::math::Affine2::from_scale(Vec2::splat(if appearance.texture_repeat > 0.0 {
            appearance.texture_repeat
        } else {
            -1.0 / TEXTURE_STUDS
        })),
        ..default()
    };
    match appearance.material {
        Material::Plastic => {}
        Material::SmoothPlastic => material.perceptual_roughness = 0.35,
        Material::Neon => {
            material.unlit = true;
            let glow = appearance.color.to_linear() * NEON_GLOW;
            material.base_color = Color::LinearRgba(glow.with_alpha(alpha));
            material.emissive = glow;
            if alpha < 1.0 {
                material.alpha_mode = AlphaMode::Add;
            }
        }
        Material::Metal => {
            material.base_color_texture = Some(textures.metal.clone());
            material.metallic = 0.65;
            material.perceptual_roughness = 0.3;
        }
        Material::Glass => {
            material.perceptual_roughness = 0.05;
            material.reflectance = 0.9;
        }
        Material::Wood => material.base_color_texture = Some(textures.wood.clone()),
        Material::Brick => material.base_color_texture = Some(textures.brick.clone()),
        Material::Grass => {
            material.base_color_texture = Some(textures.grass.clone());
            material.perceptual_roughness = 1.0;
        }
        Material::Sand => {
            material.base_color_texture = Some(textures.sand.clone());
            material.perceptual_roughness = 1.0;
        }
        Material::Rock => {
            material.base_color_texture = Some(textures.rock.clone());
            material.perceptual_roughness = 0.95;
        }
        Material::Snow => {
            material.base_color_texture = Some(textures.snow.clone());
            material.perceptual_roughness = 0.6;
        }
        Material::Water => {
            material.base_color_texture = Some(textures.water.clone());
            material.perceptual_roughness = 0.08;
            material.reflectance = 0.7;
        }
        Material::Air => {}
        Material::Slate
        | Material::Granite
        | Material::Basalt
        | Material::Limestone
        | Material::Cobblestone
        | Material::Pebble
        | Material::CrackedLava => {
            let picture = match appearance.material {
                Material::Slate | Material::Basalt => &textures.slate,
                Material::Granite => &textures.granite,
                Material::Cobblestone => &textures.cobble,
                Material::Pebble => &textures.pebble,
                Material::Limestone => &textures.concrete,
                _ => &textures.rock,
            };
            material.base_color_texture = Some(picture.clone());
            material.perceptual_roughness = 0.9;
            if appearance.material == Material::CrackedLava {
                material.emissive = appearance.color.to_linear() * 0.6;
            }
        }
        Material::Marble => {
            material.base_color_texture = Some(textures.marble.clone());
            material.perceptual_roughness = 0.25;
        }
        Material::Concrete
        | Material::Asphalt
        | Material::Pavement
        | Material::Sandstone
        | Material::Salt
        | Material::Ground
        | Material::Mud
        | Material::Fabric => {
            let picture = match appearance.material {
                Material::Concrete | Material::Asphalt => &textures.concrete,
                Material::Pavement => &textures.pavement,
                Material::Fabric => &textures.fabric,
                _ => &textures.sand,
            };
            material.base_color_texture = Some(picture.clone());
            material.perceptual_roughness = 1.0;
        }
        Material::LeafyGrass => {
            material.base_color_texture = Some(textures.grass.clone());
            material.perceptual_roughness = 1.0;
        }
        Material::WoodPlanks => material.base_color_texture = Some(textures.planks.clone()),
        Material::Ice | Material::Glacier => {
            material.perceptual_roughness = 0.1;
            material.reflectance = 0.8;
        }
        Material::Foil => {
            material.metallic = 0.9;
            material.perceptual_roughness = 0.2;
        }
        Material::DiamondPlate | Material::CorrodedMetal => {
            let plate = appearance.material == Material::DiamondPlate;
            material.base_color_texture =
                Some(if plate { textures.plate.clone() } else { textures.rust.clone() });
            material.metallic = 0.6;
            material.perceptual_roughness = 0.5;
        }
        Material::ForceField => {
            material.unlit = true;
            material.emissive = appearance.color.to_linear();
            material.base_color = appearance.color.with_alpha(alpha);
            material.alpha_mode = AlphaMode::Add;
        }
    }
    if let Some(depth) = relief(appearance.material) {
        material.parallax_depth_scale = depth;
        material.max_parallax_layer_count = 0.0;
    }
    let shine = appearance.reflectance.clamp(0.0, 1.0);
    if shine > 0.0 && !material.unlit {
        let own = material.base_color.to_linear();
        let mix = |c: f32| c + (1.0 - c) * shine;
        material.base_color =
            Color::LinearRgba(LinearRgba::new(mix(own.red), mix(own.green), mix(own.blue), own.alpha));
        material.metallic = material.metallic.max(shine);
        material.reflectance = material.reflectance.max(0.5 + 0.5 * shine);
        material.perceptual_roughness = material.perceptual_roughness.min(1.0 - 0.9 * shine);
    }
    material
}

/// How deep, in studs, the dark parts of a material's texture sink below
/// the light parts (negative: the light parts sink, like brick mortar).
fn relief(material: Material) -> Option<f32> {
    Some(match material {
        Material::Wood | Material::WoodPlanks => 0.025,
        Material::Brick => -0.08,
        Material::Grass | Material::LeafyGrass => 0.03,
        Material::Sand | Material::Snow | Material::Salt => 0.02,
        Material::Rock
        | Material::Slate
        | Material::Granite
        | Material::Basalt
        | Material::Limestone
        | Material::Cobblestone
        | Material::Pebble
        | Material::CrackedLava => 0.06,
        Material::Marble => 0.015,
        Material::Concrete
        | Material::Asphalt
        | Material::Pavement
        | Material::Sandstone
        | Material::Ground
        | Material::Mud
        | Material::Fabric => 0.015,
        Material::DiamondPlate | Material::CorrodedMetal => 0.05,
        _ => return None,
    })
}

pub(crate) fn visibility_for(appearance: &PartAppearance) -> Visibility {
    if appearance.transparency >= 0.999 { Visibility::Hidden } else { Visibility::Inherited }
}

/// One material for every part that looks the same, so the GPU draws them
/// together in big batches instead of one by one (a big map has thousands
/// of parts but only a few hundred looks).
#[derive(Resource, Default)]
pub(crate) struct SharedMaterials(std::collections::HashMap<LookKey, Handle<StandardMaterial>>);

/// A part's look, rounded to what can be told apart on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LookKey([u16; 4], u16, Material, u16, u16);

impl LookKey {
    pub(crate) fn of(a: &PartAppearance) -> Self {
        let c = a.color.to_srgba();
        let q = |x: f32| (x.clamp(0.0, 1.0) * 1000.0).round() as u16;
        let colour = [q(c.red), q(c.green), q(c.blue), q(c.alpha)];
        // Textured materials repeat by size: a quarter step is as fine as shows.
        let repeat = (a.texture_repeat * 4.0).round().clamp(0.0, 60000.0) as u16;
        Self(colour, q(a.transparency), a.material, repeat, q(a.reflectance))
    }
}

/// Whether anything but the cache holds `handle`.
pub(crate) fn in_use<A: Asset>(handle: &Handle<A>) -> bool {
    match handle {
        Handle::Strong(arc) => std::sync::Arc::strong_count(arc) > 1,
        Handle::Uuid(..) => true,
    }
}

/// Lets go of the cached materials no part uses any more.
fn forget_unused_materials(
    mut shared: ResMut<SharedMaterials>,
    mut textured: ResMut<MeshTextures>,
    mut surfaces: ResMut<crate::surfaces::SurfacePictures>,
    mut frame: Local<u32>,
    mut warned: Local<u32>,
) {
    *frame = frame.wrapping_add(1);
    let low = crate::memory_low();
    if !frame.is_multiple_of(300) && *warned == low {
        return;
    }
    let passes = if *warned == low { 1 } else { 2 };
    *warned = low;
    for _ in 0..passes {
        textured.loaded.retain(|_, h| h.as_ref().is_none_or(in_use));
        shared.0.retain(|_, h| in_use(h));
        textured.materials.retain(|_, h| in_use(h));
        surfaces.forget_unused();
    }
}

impl SharedMaterials {
    pub(crate) fn get(
        &mut self,
        appearance: &PartAppearance,
        textures: &MaterialTextures,
        materials: &mut Assets<StandardMaterial>,
    ) -> Handle<StandardMaterial> {
        let appearance = crate::tint::plain(appearance);
        self.0
            .entry(LookKey::of(&appearance))
            .or_insert_with(|| materials.add(crate::tint::material(&appearance, textures)))
            .clone()
    }

    /// Whether any part drawn is neon.
    pub(crate) fn glows(&self) -> bool {
        self.0.iter().any(|(key, handle)| key.2 == Material::Neon && in_use(handle))
    }

    pub(crate) fn holds(&self, appearance: &PartAppearance, handle: &Handle<StandardMaterial>) -> bool {
        self.0.get(&LookKey::of(appearance)) == Some(handle)
    }
}

/// A part whose look changed: its material, visibility and whether it
/// casts no shadow now.
type ChangedLook<'a> = (
    Entity,
    &'a PartAppearance,
    &'a mut MeshMaterial3d<StandardMaterial>,
    &'a mut Visibility,
    Has<bevy::light::NotShadowCaster>,
    &'a PartMeshTexture,
    Has<crate::surfaces::SurfaceShown>,
    Has<ShadowTwin>,
);

fn update_materials(
    mut commands: Commands,
    textures: Res<MaterialTextures>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut shared: ResMut<SharedMaterials>,
    changes: Res<PartChanges>,
    mut parts: Query<ChangedLook, crate::clusters::Seen>,
) {
    let _timed = TimedSync::dressing();
    for entity in changes.of(part_changes::LOOK) {
        let Ok((entity, appearance, mut handle, mut visibility, shadowless, texture, surfaced, twin)) =
            parts.get_mut(entity)
        else {
            continue;
        };
        // A part with its own picture has its own material (see
        // use_mesh_textures), as has one with a surface (see use_surfaces).
        if texture.0.is_empty() && !surfaced {
            let wanted = shared.get(appearance, &textures, &mut materials);
            if handle.0 != wanted {
                handle.0 = wanted;
            }
        }
        visibility.set_if_neq(visibility_for(appearance));
        if appearance.shadow == shadowless && !twin {
            if appearance.shadow {
                commands.entity(entity).remove::<bevy::light::NotShadowCaster>();
            } else {
                commands.entity(entity).insert(bevy::light::NotShadowCaster);
            }
        }
    }
}

fn update_meshes(
    meshes: Res<PartMeshes>,
    changes: Res<PartChanges>,
    mut parts: Query<(&PartGeometry, &mut Mesh3d), crate::clusters::Seen>,
) {
    let _timed = TimedSync::dressing();
    for entity in changes.of(part_changes::SHAPE) {
        let Ok((geometry, mut mesh)) = parts.get_mut(entity) else { continue };
        let wanted = meshes.get(geometry.0);
        if mesh.0 != wanted {
            mesh.0 = wanted;
        }
    }
}

/// Draws parts that have a model file with that model (once it's read),
/// and puts their own shape back when the file is taken away.
fn use_mesh_files(
    part_meshes: Res<PartMeshes>,
    mut files: ResMut<crate::mesh_files::MeshFiles>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut changes: ResMut<PartChanges>,
    mut parts: Query<(Entity, &PartMeshFile, &PartGeometry, &mut Mesh3d), crate::clusters::Seen>,
    mut seen: Local<crate::pictures::Seen>,
    mut waiting: Local<std::collections::HashSet<Entity>>,
) {
    let _timed = TimedSync::dressing();
    // A model is read once (or found missing) and stays so until the
    // game's files change or more come from the Hub: only parts whose
    // file or shape changed since then, or whose model just arrived, need
    // looking at. (Parts whose model was read already get the same mesh
    // back.)
    let arrived = files.poll(&mut meshes);
    if arrived {
        waiting.retain(|e| parts.contains(*e));
    }
    let mut due: Vec<Entity> = changes.of(part_changes::FILE | part_changes::SHAPE).collect();
    if seen.check() != crate::pictures::Forget::Nothing {
        due.extend(parts.iter().filter(|(_, file, ..)| !file.0.is_empty()).map(|(entity, ..)| entity));
    } else if arrived {
        due.extend(waiting.iter().copied());
    }
    for entity in due {
        let Ok((entity, file, geometry, mut mesh)) = parts.get_mut(entity) else { continue };
        let wanted = if file.0.is_empty() {
            waiting.remove(&entity);
            part_meshes.get(geometry.0)
        } else {
            changes.modelled.insert(entity);
            match files.find(&file.0) {
                crate::mesh_files::Found::Ready(found) => {
                    waiting.remove(&entity);
                    found.unwrap_or_else(|| part_meshes.get(geometry.0))
                }
                crate::mesh_files::Found::Loading => {
                    waiting.insert(entity);
                    files.pending(&mut meshes)
                }
                crate::mesh_files::Found::Again => {
                    waiting.insert(entity);
                    part_meshes.get(geometry.0)
                }
            }
        };
        if mesh.0 != wanted {
            mesh.0 = wanted;
            changes.also(entity, part_changes::MESH);
        }
    }
}

/// How far away, in times its biggest side, a detailed model switches to
/// its first rough copy on the reference screen (and, a little nearer,
/// back): its smallest details are then about a pixel or two across. Each
/// rougher copy after it is drawn from twice as far.
const FAR_MODEL: f32 = 80.0;

/// Draws detailed models far from the camera with their rough copies (see
/// [`crate::mesh_files::Model::simplified`]), a few times a second.
fn model_detail(
    files: Res<crate::mesh_files::MeshFiles>,
    quality: Option<Res<GraphicsQuality>>,
    cameras: Query<DetailCamera, MainCamera>,
    mut changes: ResMut<PartChanges>,
    mut parts: Query<(&PartMeshFile, &Transform, &mut Mesh3d), crate::clusters::Parts>,
    beat: Res<Beat>,
) {
    let _timed = TimedSync::dressing();
    if !beat.every(10) || files.is_empty() {
        return;
    }
    let Some((eye, camera, lens)) = cameras.iter().next() else {
        return;
    };
    let eye = eye.translation();
    let scale = detail_scale(camera, lens, quality.as_deref());
    let mut swapped = Vec::new();
    for &entity in &changes.modelled {
        let Ok((file, transform, mut mesh)) = parts.get_mut(entity) else { continue };
        if file.0.is_empty() {
            continue;
        }
        let Some(levels) = files.levels(mesh.0.id()) else {
            continue;
        };
        let size = transform.scale.max_element().max(0.01);
        let away = transform.translation.distance(eye) / size * scale;
        let showing = levels.iter().position(|m| *m == mesh.0).unwrap_or(0);
        let wanted = pick_level(away, showing, levels.len(), |level| FAR_MODEL * (1 << (level - 1)) as f32);
        if mesh.0 != levels[wanted] {
            mesh.0 = levels[wanted].clone();
            swapped.push(entity);
        }
    }
    for entity in swapped {
        changes.also(entity, part_changes::MESH);
    }
}

/// The level of detail to draw `away` (see [`detail_scale`]) from, of
/// `count`, where level `l` is drawn from `from(l)` on: a level already
/// showing stays a tenth nearer, so a part at the edge doesn't flicker.
fn pick_level(away: f32, showing: usize, count: usize, from: impl Fn(usize) -> f32) -> usize {
    (1..count)
        .rev()
        .find(|&level| away > if showing >= level { from(level) * 0.9 } else { from(level) })
        .unwrap_or(0)
}

/// Only the sun sees this layer.
pub(crate) const SHADOW_LAYER: usize = 1;

/// A copy of a detailed model's part, drawn only into the sun's shadow
/// with the model's rough copy.
#[derive(Component)]
pub(crate) struct ShadowTwin(pub(crate) Entity);

type TwinPart = (
    &'static PartMeshFile,
    &'static PartAppearance,
    &'static Mesh3d,
    &'static MeshMaterial3d<StandardMaterial>,
    Option<&'static ShadowTwin>,
);

#[allow(clippy::too_many_arguments)]
fn shadow_twins(
    mut commands: Commands,
    files: Res<crate::mesh_files::MeshFiles>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut plain: Local<Option<Handle<StandardMaterial>>>,
    mut changes: ResMut<PartChanges>,
    parts: Query<TwinPart, crate::clusters::Parts>,
    mut twins: Query<&mut Mesh3d, (With<ChildOf>, Without<PartLink>)>,
    beat: Res<Beat>,
) {
    let _timed = TimedSync::dressing();
    if !beat.every(10) {
        return;
    }
    // (Only parts with a model, or that had one, have or need a twin.)
    changes.modelled.retain(|&entity| {
        let Ok((file, appearance, mesh, material, twin)) = parts.get(entity) else {
            return false;
        };
        let shadow = (!file.0.is_empty() && appearance.shadow)
            .then(|| files.shadow(mesh.0.id()))
            .flatten()
            .filter(|_| materials.get(&material.0).is_some_and(|m| m.alpha_mode == AlphaMode::Opaque));
        match (shadow, twin) {
            (Some(shadow), Some(twin)) => {
                if let Ok(mut m) = twins.get_mut(twin.0)
                    && m.0 != shadow
                {
                    m.0 = shadow;
                }
            }
            (Some(shadow), None) => {
                let plain = plain.get_or_insert_with(|| materials.add(StandardMaterial::default())).clone();
                let child = commands
                    .spawn((
                        Mesh3d(shadow),
                        MeshMaterial3d(plain),
                        Transform::IDENTITY,
                        Visibility::Inherited,
                        bevy::camera::visibility::RenderLayers::layer(SHADOW_LAYER),
                        ChildOf(entity),
                    ))
                    .id();
                commands.entity(entity).insert((ShadowTwin(child), bevy::light::NotShadowCaster));
            }
            (None, Some(twin)) => {
                commands.entity(twin.0).despawn();
                let mut e = commands.entity(entity);
                e.remove::<ShadowTwin>();
                if appearance.shadow {
                    e.remove::<bevy::light::NotShadowCaster>();
                }
            }
            (None, None) => {}
        }
        !file.0.is_empty()
    });
}

/// The camera, for which level of detail to draw.
type DetailCamera = (&'static GlobalTransform, &'static Camera, &'static Projection);

/// A part whose shape may be drawn with fewer sides far away.
type DetailedShape = (
    &'static PartGeometry,
    &'static PartMeshFile,
    &'static Transform,
    &'static Visibility,
    &'static mut Mesh3d,
);

/// Draws balls and cylinders far from the camera with fewer sides, a few
/// times a second. Parts merged into a cluster are left as they are.
fn shape_detail(
    part_meshes: Res<PartMeshes>,
    quality: Option<Res<GraphicsQuality>>,
    cameras: Query<DetailCamera, MainCamera>,
    mut parts: Query<
        DetailedShape,
        (With<PartLink>, Without<crate::surfaces::SurfaceShown>, crate::clusters::Seen),
    >,
    beat: Res<Beat>,
) {
    let _timed = TimedSync::dressing();
    if !beat.every(10) {
        return;
    }
    let Some((eye, camera, lens)) = cameras.iter().next() else {
        return;
    };
    let eye = eye.translation();
    let scale = detail_scale(camera, lens, quality.as_deref());
    for (geometry, file, transform, visibility, mut mesh) in &mut parts {
        let rough = part_meshes.rough(geometry.0);
        if rough.is_empty() {
            continue;
        }
        if !file.0.is_empty() || *visibility == Visibility::Hidden {
            continue;
        }
        let size = transform.scale.max_element().max(0.01);
        let away = transform.translation.distance(eye) / size * scale;
        let showing = rough.iter().position(|(_, m)| *m == mesh.0).map_or(0, |s| s + 1);
        let wanted = match pick_level(away, showing, rough.len() + 1, |level| rough[level - 1].0) {
            0 => part_meshes.get(geometry.0),
            level => rough[level - 1].1.clone(),
        };
        if mesh.0 != wanted {
            mesh.0 = wanted;
        }
    }
}

/// Pictures for parts' models, by name (None when one couldn't be read),
/// and one material for every part that shows the same picture the same
/// way, so they draw together.
#[derive(Resource, Default)]
struct MeshTextures {
    loaded: std::collections::HashMap<String, Option<Handle<Image>>>,
    /// Pictures being read and unpacked away from the frame, so a map full
    /// of them doesn't stall while they come in.
    loading: std::collections::HashMap<String, bevy::tasks::Task<Option<(Image, u32)>>>,
    /// One material for each look and picture, shared by every part with
    /// both, so they draw together.
    materials: std::collections::HashMap<(LookKey, String), Handle<StandardMaterial>>,
    /// Parts showing their colour until their picture arrives.
    waiting: std::collections::HashSet<Entity>,
    drawn_waiting: bool,
    seen: crate::pictures::Seen,
}

#[derive(Resource, Default)]
pub struct DrawnImages(std::collections::HashMap<String, (u64, Handle<Image>)>);

impl DrawnImages {
    fn get(&mut self, name: &str, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        if let Some((_, handle)) = self.0.get(name) {
            return Some(handle.clone());
        }
        let drawn = playlibre_script::drawn::image(name)?;
        let handle = images.add(drawn_view(&drawn)?);
        self.0.insert(name.to_owned(), (drawn.version, handle.clone()));
        Some(handle)
    }
}

fn drawn_view(drawn: &playlibre_script::drawn::Drawn) -> Option<Image> {
    let [w, h] = drawn.size;
    let pixels = drawn.rgba.get(..w * h * 4)?.to_vec();
    crate::pictures::view_from_pixels(pixels, w as u32, h as u32, bevy::image::ImageSampler::linear(), false)
}

fn refresh_drawn_images(
    mut drawn: ResMut<DrawnImages>,
    mut images: ResMut<Assets<Image>>,
    mut seen: Local<u64>,
) {
    let _timed = TimedSync::dressing();
    let changes = playlibre_script::drawn::changes();
    if std::mem::replace(&mut *seen, changes) == changes {
        return;
    }
    drawn.0.retain(|name, (version, handle)| {
        let Some(now) = playlibre_script::drawn::image(name) else {
            return false;
        };
        if now.version != *version {
            if let Some(image) = drawn_view(&now) {
                let _ = images.insert(handle.id(), image);
            }
            *version = now.version;
        }
        true
    });
}

/// A part that may wrap a picture over its model.
type TexturedPart =
    (&'static PartMeshTexture, &'static PartAppearance, &'static mut MeshMaterial3d<StandardMaterial>);

/// Wraps a part's picture over its model, in place of its colour.
#[allow(clippy::too_many_arguments)]
fn use_mesh_textures(
    textures: Res<MaterialTextures>,
    mut cache: ResMut<MeshTextures>,
    mut stream: ResMut<crate::picture_stream::PictureStream>,
    mut drawn: ResMut<DrawnImages>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut shared: ResMut<SharedMaterials>,
    mut changes: ResMut<PartChanges>,
    mut parts: Query<TexturedPart, (Without<crate::surfaces::SurfaceShown>, crate::clusters::Seen)>,
) {
    let _timed = TimedSync::dressing();
    // Other folders: the same names may be other pictures now, so waiting
    // parts look again. Files from the Hub: the pictures that couldn't be
    // read are looked for again; the ones showing stay.
    let forget = cache.seen.check();
    let mut arrived = forget != crate::pictures::Forget::Nothing || cache.drawn_waiting;
    cache.drawn_waiting = false;
    match forget {
        crate::pictures::Forget::All => {
            cache.loaded.clear();
            cache.loading.clear();
            cache.materials.clear();
        }
        crate::pictures::Forget::Missing => cache.loaded.retain(|_, p| p.is_some()),
        crate::pictures::Forget::Nothing => {}
    }
    let cache = &mut *cache;
    cache.loading.retain(|name, task| {
        if !task.is_finished() {
            return true;
        }
        let image = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
        let handle = image.map(|(image, full)| {
            let sampler = image.sampler.clone();
            let handle = images.add(image);
            if let Some(image) = images.get(&handle) {
                stream.add(handle.id(), name, sampler, image, full);
            }
            handle
        });
        cache.loaded.insert(name.clone(), handle);
        arrived = true;
        false
    });
    let mut due: Vec<Entity> = changes.of(part_changes::PICTURE | part_changes::LOOK).collect();
    if arrived {
        // Forget parts that are gone.
        cache.waiting.retain(|e| parts.contains(*e));
        due.extend(cache.waiting.iter().copied());
    }
    for entity in due {
        let Ok((texture, appearance, mut handle)) = parts.get_mut(entity) else { continue };
        changes.also(entity, part_changes::MATERIAL);
        if texture.0.is_empty() {
            cache.waiting.remove(&entity);
            let usual = shared.get(appearance, &textures, &mut materials);
            if handle.0 != usual {
                handle.0 = usual;
            }
            continue;
        }
        let picture = if texture.0.starts_with(playlibre_script::drawn::PREFIX) {
            let picture = drawn.get(&texture.0, &mut images);
            if picture.is_none() {
                cache.drawn_waiting = true;
                cache.waiting.insert(entity);
                handle.0 = shared.get(appearance, &textures, &mut materials);
                continue;
            }
            picture
        } else {
            match cache.loaded.get(&texture.0) {
                Some(picture) => picture.clone(),
                None => {
                    if !cache.loading.contains_key(&texture.0) {
                        let name = texture.0.clone();
                        let pool =
                            bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
                        let task = pool.spawn(crate::picture_stream::load_start(
                            name,
                            crate::pictures::sharp_sampler(false),
                        ));
                        cache.loading.insert(texture.0.clone(), task);
                    }
                    // Its colour until the picture is ready.
                    cache.waiting.insert(entity);
                    handle.0 = shared.get(appearance, &textures, &mut materials);
                    continue;
                }
            }
        };
        cache.waiting.remove(&entity);
        let Some(picture) = picture else {
            handle.0 = shared.get(appearance, &textures, &mut materials);
            continue;
        };
        let key = (LookKey::of(appearance), texture.0.clone());
        let material = cache
            .materials
            .entry(key)
            .or_insert_with(|| {
                let mut material = material_for(appearance, &textures);
                let alpha = material.base_color.alpha();
                material.base_color = Color::srgba(1.0, 1.0, 1.0, alpha);
                material.base_color_texture = Some(picture);
                materials.add(material)
            })
            .clone();
        if handle.0 != material {
            handle.0 = material;
        }
    }
}

/// Whether the right mouse button turns the camera now: from a press on
/// the view until it is let go, or the window loses focus.
#[derive(Resource, Default)]
pub struct Turning(pub bool);

#[derive(Resource, Default)]
pub struct Trackpad(pub bool);

const TRACKPAD_TURN: f32 = 0.004;

/// A mouse move this far in one frame in a browser is the jump some take
/// when the pointer locks or unlocks, not the player's hand.
const MOST_WEB_MOVE: f32 = 600.0;

#[allow(clippy::too_many_arguments)]
fn camera_controls(
    mut engine: NonSendMut<EngineState>,
    capture: Res<InputCapture>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    time: Res<Time>,
    gamepads: Query<&Gamepad>,
    in_menu: Res<crate::devices::PadsInMenu>,
    mut touch: ResMut<crate::devices::VirtualInput>,
    mut rigs: Query<(&mut CameraRig, &mut Transform)>,
    mut turning: ResMut<Turning>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut motion_between: ResMut<crate::between::Motion>,
    (mut pinches, trackpad): (MessageReader<bevy::input::gestures::PinchGesture>, Res<Trackpad>),
) {
    let scripted = engine.is_playing()
        && !capture.keyboard
        && engine.session.as_ref().is_some_and(|s| s.mouse_behavior().lock != MouseLock::Free);
    let pressed = mouse.pressed(MouseButton::Right) && windows.iter().any(|w| w.focused);
    let started = !turning.0 && pressed && mouse.just_pressed(MouseButton::Right) && !capture.pointer;
    turning.0 = pressed && (turning.0 || started);
    let held = scripted || turning.0;
    let delta =
        if started || (WEB && motion.delta.length() > MOST_WEB_MOVE) { Vec2::ZERO } else { motion.delta };
    let pad = crate::devices::read_pads(gamepads.iter().filter(|_| !in_menu.0));
    // Fingers dragging and the right stick look round too.
    let turn = pad.look * crate::devices::LOOK_SPEED * time.delta_secs() + touch.look * 0.006;
    let pad_zoom = pad.zoom + std::mem::take(&mut touch.zoom);
    touch.look = Vec2::ZERO;
    motion_between.turning = false;
    motion_between.turn_rate = pad.look * crate::devices::LOOK_SPEED;
    let pinch: f32 = pinches.read().map(|p| crate::camera::pinch_lines(p.0)).sum();
    let swiping = if WEB { trackpad.0 } else { scroll.unit == MouseScrollUnit::Pixel };
    let (scroll_lines, swipe, pinch) = if capture.pointer {
        (0.0, Vec2::ZERO, 0.0)
    } else if swiping {
        (0.0, scroll.delta * TRACKPAD_TURN, pinch)
    } else {
        let lines = match scroll.unit {
            MouseScrollUnit::Line => scroll.delta.y,
            MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
        };
        (lines, Vec2::ZERO, pinch)
    };
    for (mut rig, mut transform) in &mut rigs {
        // In first person the mouse looks round without a button held.
        let looking = held || (first_person(&rig) && !capture.keyboard);
        motion_between.turning |= looking;
        if looking {
            rig.yaw -= delta.x * crate::camera::MOUSE_TURN.0;
            rig.pitch -= delta.y * crate::camera::MOUSE_TURN.1;
        }
        rig.yaw -= turn.x + swipe.x;
        rig.pitch =
            (rig.pitch + turn.y - swipe.y).clamp(-crate::camera::MOST_PITCH, crate::camera::MOST_PITCH);
        // Following, the comma and full stop keys swing the camera round
        // in steps, and I and O zoom, as well as the mouse.
        let mut zoom_lines = scroll_lines + pad_zoom + pinch;
        rig.yaw += pad.swing * std::f32::consts::FRAC_PI_4;
        if rig.mode == CameraMode::Follow && !capture.keyboard {
            if keys.just_pressed(KeyCode::Comma) {
                rig.yaw += std::f32::consts::FRAC_PI_4;
            }
            if keys.just_pressed(KeyCode::Period) {
                rig.yaw -= std::f32::consts::FRAC_PI_4;
            }
            if keys.just_pressed(KeyCode::KeyI) {
                zoom_lines += 1.0;
            }
            if keys.just_pressed(KeyCode::KeyO) {
                zoom_lines -= 1.0;
            }
        }
        rig.yaw = (rig.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        transform.rotation = rig.rotation();
        match rig.mode {
            CameraMode::Fly => {
                if !capture.keyboard && looking {
                    let mut dir = Vec3::ZERO;
                    let (fwd, right) = (transform.forward().as_vec3(), transform.right().as_vec3());
                    if keys.pressed(KeyCode::KeyW) {
                        dir += fwd;
                    }
                    if keys.pressed(KeyCode::KeyS) {
                        dir -= fwd;
                    }
                    if keys.pressed(KeyCode::KeyD) {
                        dir += right;
                    }
                    if keys.pressed(KeyCode::KeyA) {
                        dir -= right;
                    }
                    if keys.pressed(KeyCode::KeyE) {
                        dir += Vec3::Y;
                    }
                    if keys.pressed(KeyCode::KeyQ) {
                        dir -= Vec3::Y;
                    }
                    let boost = if keys.pressed(KeyCode::ShiftLeft) { 3.0 } else { 1.0 };
                    transform.translation +=
                        dir.normalize_or_zero() * rig.fly_speed * boost * time.delta_secs();
                }
                if scroll_lines + pinch != 0.0 {
                    let fwd = transform.forward().as_vec3();
                    transform.translation += fwd * (scroll_lines + pinch) * 3.0;
                }
            }
            CameraMode::Follow => {
                rig.zoom = crate::camera::zoom(rig.zoom, zoom_lines);
            }
        }
        engine.show_rig(*rig, motion_between.aside);
    }
}

/// The script-facing key for a Bevy key, if scripts know it.
pub fn script_key(key: KeyCode) -> Option<playlibre_instance::KeyCode> {
    use playlibre_instance::KeyCode as K;
    Some(match key {
        KeyCode::KeyA => K::A,
        KeyCode::KeyB => K::B,
        KeyCode::KeyC => K::C,
        KeyCode::KeyD => K::D,
        KeyCode::KeyE => K::E,
        KeyCode::KeyF => K::F,
        KeyCode::KeyG => K::G,
        KeyCode::KeyH => K::H,
        KeyCode::KeyI => K::I,
        KeyCode::KeyJ => K::J,
        KeyCode::KeyK => K::K,
        KeyCode::KeyL => K::L,
        KeyCode::KeyM => K::M,
        KeyCode::KeyN => K::N,
        KeyCode::KeyO => K::O,
        KeyCode::KeyP => K::P,
        KeyCode::KeyQ => K::Q,
        KeyCode::KeyR => K::R,
        KeyCode::KeyS => K::S,
        KeyCode::KeyT => K::T,
        KeyCode::KeyU => K::U,
        KeyCode::KeyV => K::V,
        KeyCode::KeyW => K::W,
        KeyCode::KeyX => K::X,
        KeyCode::KeyY => K::Y,
        KeyCode::KeyZ => K::Z,
        KeyCode::Digit0 => K::Zero,
        KeyCode::Digit1 => K::One,
        KeyCode::Digit2 => K::Two,
        KeyCode::Digit3 => K::Three,
        KeyCode::Digit4 => K::Four,
        KeyCode::Digit5 => K::Five,
        KeyCode::Digit6 => K::Six,
        KeyCode::Digit7 => K::Seven,
        KeyCode::Digit8 => K::Eight,
        KeyCode::Digit9 => K::Nine,
        KeyCode::Space => K::Space,
        KeyCode::Enter => K::Return,
        KeyCode::Tab => K::Tab,
        KeyCode::Backspace => K::Backspace,
        KeyCode::Escape => K::Escape,
        KeyCode::ShiftLeft => K::LeftShift,
        KeyCode::ShiftRight => K::RightShift,
        KeyCode::ControlLeft => K::LeftControl,
        KeyCode::ControlRight => K::RightControl,
        KeyCode::AltLeft => K::LeftAlt,
        KeyCode::AltRight => K::RightAlt,
        KeyCode::ArrowUp => K::Up,
        KeyCode::ArrowDown => K::Down,
        KeyCode::ArrowLeft => K::Left,
        KeyCode::ArrowRight => K::Right,
        KeyCode::Slash => K::Slash,
        _ => return None,
    })
}

/// Passes key presses and releases to the play session's scripts and prompts.
#[allow(clippy::too_many_arguments)]
fn forward_keys(
    mut engine: NonSendMut<EngineState>,
    capture: Res<InputCapture>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    gamepads: Query<(Entity, &Gamepad)>,
    in_menu: Res<crate::devices::PadsInMenu>,
    touch: Res<crate::devices::VirtualInput>,
    mut screen: ResMut<crate::devices::ScreenTouches>,
    time: Res<Time>,
    mut rumble: MessageWriter<GamepadRumbleRequest>,
    mut last: Local<Option<playlibre_instance::UserInputType>>,
    mut vibrating: Local<bool>,
    mut rumbling: Local<bool>,
    mut pad_axes: Local<[Vec3; 4]>,
    // When the labels and whether to show the touch controls were last asked.
    mut asked: Local<(f64, Option<f64>)>,
    mut stick_was: Local<Option<crate::devices::NavDirection>>,
) {
    use playlibre_instance::UserInputType;
    let phone = cfg!(any(target_os = "android", target_os = "ios"));
    let engine = &mut *engine;
    let Some(session) = engine.session.as_mut() else {
        crate::devices::GUI_NAVIGATING.store(false, std::sync::atomic::Ordering::Relaxed);
        screen.touches.clear();
        screen.presses.clear();
        screen.buttons.clear();
        screen.controls_hidden = false;
        screen.jump_hidden = false;
        // A game that stops leaves the motor off.
        if std::mem::take(&mut *vibrating) {
            screen.vibration = Some(0.0);
        }
        if std::mem::take(&mut *rumbling) {
            for (gamepad, _) in &gamepads {
                rumble.write(GamepadRumbleRequest::Stop { gamepad });
            }
        }
        return;
    };
    let last = last.get_or_insert(if phone || touch.touched {
        UserInputType::Touch
    } else {
        UserInputType::Keyboard
    });
    for (name, pressed) in std::mem::take(&mut screen.presses) {
        session.press_touch_button(&name, pressed);
    }
    // (Only drawn for fingers.)
    screen.buttons = if phone || touch.touched { session.touch_buttons() } else { Vec::new() };
    if let Some(strength) = session.take_vibration() {
        *vibrating = strength > 0.0;
        screen.vibration = Some(strength);
    }
    if let Some([strong_motor, weak_motor]) = session.take_rumble() {
        *rumbling = strong_motor > 0.0 || weak_motor > 0.0;
        for (gamepad, _) in &gamepads {
            rumble.write(GamepadRumbleRequest::Stop { gamepad });
            if *rumbling {
                rumble.write(GamepadRumbleRequest::Add {
                    gamepad,
                    duration: std::time::Duration::from_secs(600),
                    intensity: GamepadRumbleIntensity { strong_motor, weak_motor },
                });
            }
        }
    }
    let now = time.elapsed_secs_f64();
    let touches = std::mem::take(&mut screen.touches);
    let touched_now = !touches.is_empty();
    for one in touches {
        session.touch(one, now);
    }
    session.touch_tick(now);
    // (Asked in Luau, which takes longer than the rest of this together.)
    let ask = asked_again(&mut asked.1, now);
    if ask {
        screen.controls_hidden = !session.touch_controls_shown();
    }
    screen.jump_hidden = !session.can_jump();
    // A controller's buttons stand in for the mouse button and keys.
    let pads = || gamepads.iter().map(|(_, p)| p).filter(|_| !in_menu.0);
    gui_navigation(session, &capture, &keys, pads(), &mut stick_was, ask);
    let pad = crate::devices::read_pads(pads());
    for (key, down) in crate::devices::pad_buttons(pads()) {
        if down {
            session.input_began(playlibre_script::UserInput::Pad(key), false);
        } else {
            session.input_ended(playlibre_script::UserInput::Pad(key), false);
        }
    }
    if let Some(down) = pad.click {
        if down {
            session.input_began(playlibre_script::UserInput::MouseButton1, false);
        } else {
            session.input_ended(playlibre_script::UserInput::MouseButton1, false);
        }
    }
    if let Some(down) = pad.interact {
        let key = session.active_prompt().map(|p| p.key).unwrap_or(playlibre_instance::KeyCode::E);
        if down {
            session.input_began(playlibre_script::UserInput::Key(key), false);
        } else {
            session.input_ended(playlibre_script::UserInput::Key(key), false);
        }
    }
    if pad.tool {
        session.input_began(playlibre_script::UserInput::Key(playlibre_instance::KeyCode::One), false);
        session.input_ended(playlibre_script::UserInput::Key(playlibre_instance::KeyCode::One), false);
    }
    for (slot, (key, at)) in pad_axes.iter_mut().zip(crate::devices::pad_axes(pads())) {
        if (at - *slot).length() > 1e-3 || (at == Vec3::ZERO && *slot != Vec3::ZERO) {
            let delta = at - *slot;
            *slot = at;
            let v = |v: Vec3| playlibre_instance::Vec3::new(v.x, v.y, v.z);
            let change = playlibre_script::InputChange::Pad { key, position: v(at), delta: v(delta) };
            session.input_changed(change, false);
        }
    }
    // What scripts are told the player plays with.
    if pad.used {
        *last = UserInputType::Gamepad1;
    } else if touched_now || touch.stick != Vec2::ZERO || touch.jump || touch.look != Vec2::ZERO {
        *last = UserInputType::Touch;
    } else if keys.get_just_pressed().next().is_some() {
        *last = UserInputType::Keyboard;
    } else if mouse.just_pressed(MouseButton::Left) {
        *last = UserInputType::MouseButton1;
    } else if mouse.just_pressed(MouseButton::Right) {
        *last = UserInputType::MouseButton2;
    } else if mouse.just_pressed(MouseButton::Middle) {
        *last = UserInputType::MouseButton3;
    }
    // Phones and tablets have neither a keyboard nor a mouse (unless one is
    // plugged in, which scripts then see once it's used).
    session.set_devices(playlibre_script::Devices {
        touch: phone || touch.touched,
        gamepad: !gamepads.is_empty(),
        last: *last,
        keyboard: !phone || *last == UserInputType::Keyboard,
        mouse: !phone
            || matches!(
                *last,
                UserInputType::MouseButton1
                    | UserInputType::MouseButton2
                    | UserInputType::MouseButton3
                    | UserInputType::MouseWheel
                    | UserInputType::MouseMovement
            ),
        vibration: cfg!(target_os = "android"),
        rumble: !gamepads.is_empty(),
    });
    if !capture.keyboard {
        for key in keys.get_just_pressed().filter_map(|k| script_key(*k)) {
            session.input_began(playlibre_script::UserInput::Key(key), false);
        }
    }
    if now - asked.0 > 0.25 {
        asked.0 = now;
        session.refresh_action_labels();
    }
    // Releases always go through, so nothing is left held down.
    for key in keys.get_just_released().filter_map(|k| script_key(*k)) {
        session.input_ended(playlibre_script::UserInput::Key(key), false);
    }
    engine.log.extend(session.take_log());
}

/// Moving round the game's GUI with a controller (the d-pad or left stick
/// to move, A to press, B to stop, the back button to start or stop) or the
/// keyboard (`\` to start or stop, the arrow keys to move, Enter to press).
fn gui_navigation<'a>(
    session: &mut crate::session::PlaySession,
    capture: &InputCapture,
    keys: &ButtonInput<KeyCode>,
    gamepads: impl IntoIterator<Item = &'a Gamepad>,
    stick_was: &mut Option<crate::devices::NavDirection>,
    ask: bool,
) {
    let nav = crate::devices::read_nav(gamepads);
    let keyboard = !capture.keyboard;
    let pushed = nav.step.is_some() || nav.stick.is_some() || nav.press || nav.back || nav.toggle;
    if !ask && !pushed && keys.get_just_pressed().next().is_none() {
        // Nothing to move with: what is selected only matters to the arrow keys.
        *stick_was = None;
        return;
    }
    let selected = session.gui_selected().is_some();
    let mut asked = false;
    if selected {
        // The stick moves once each time it's pushed a new way.
        let mut way = nav.step.or(nav.stick.filter(|w| *stick_was != Some(*w)));
        if keyboard {
            for (key, w) in ARROWS {
                if keys.just_pressed(key) {
                    way = Some(w);
                }
            }
        }
        if let Some(way) = way {
            session.gui_navigate(way.name());
            asked = true;
        }
        if nav.press || (keyboard && keys.just_pressed(KeyCode::Enter)) {
            session.gui_press_selected();
            asked = true;
        }
        if nav.back {
            session.gui_navigate("Clear");
            asked = true;
        }
    }
    *stick_was = nav.stick;
    if nav.toggle || (keyboard && keys.just_pressed(KeyCode::Backslash)) {
        session.gui_navigate("Toggle");
        asked = true;
    }
    let navigating = if asked { session.gui_selected().is_some() } else { selected };
    crate::devices::GUI_NAVIGATING.store(navigating, std::sync::atomic::Ordering::Relaxed);
}

/// The arrow keys, and the way each moves round the GUI.
const ARROWS: [(KeyCode, crate::devices::NavDirection); 4] = [
    (KeyCode::ArrowUp, crate::devices::NavDirection::Up),
    (KeyCode::ArrowDown, crate::devices::NavDirection::Down),
    (KeyCode::ArrowLeft, crate::devices::NavDirection::Left),
    (KeyCode::ArrowRight, crate::devices::NavDirection::Right),
];

/// WASD relative to where the camera faces, Space to jump.
#[allow(clippy::too_many_arguments)]
fn play_input(
    engine: NonSend<EngineState>,
    capture: Res<InputCapture>,
    keys: Res<ButtonInput<KeyCode>>,
    rigs: Query<(&Transform, &CameraRig)>,
    gamepads: Query<&Gamepad>,
    in_menu: Res<crate::devices::PadsInMenu>,
    touch: Res<crate::devices::VirtualInput>,
    mut input: ResMut<PlayInput>,
    mut walk: ResMut<Walking>,
) {
    input.0 = CharacterInput::default();
    walk.0 = None;
    if !engine.is_playing() {
        return;
    }
    // A controller's left stick and the on-screen stick walk (and drive).
    let pad = crate::devices::read_pads(gamepads.iter().filter(|_| !in_menu.0));
    // A game can hand walking over to its scripts (`Scriptable`).
    let modes = engine.session.as_ref().map(|s| s.movement_modes()).unwrap_or_default();
    let on_screen = if modes.touch_off { Vec2::ZERO } else { touch.stick };
    let now = Walk {
        stick: (pad.stick + on_screen).clamp_length_max(1.0),
        jump: pad.jump || touch.jump,
        keys: !capture.keyboard && !modes.keys_off,
        first_person: rigs.iter().any(|(_, rig)| first_person(rig)),
    };
    let turn = rigs.iter().next().map(|(t, _)| t.rotation).unwrap_or_default();
    // (A key let go again within the frame was pressed too.)
    input.0 = now.input(|key| keys.pressed(key) || keys.just_pressed(key), turn);
    walk.0 = Some(now);
}

/// What the character's input is made of besides the keys and the camera.
#[derive(Clone, Copy)]
pub(crate) struct Walk {
    stick: Vec2,
    jump: bool,
    keys: bool,
    first_person: bool,
}

/// The last game frame's [`Walk`], while a game is played.
#[derive(Resource, Default)]
pub(crate) struct Walking(pub Option<Walk>);

impl Walk {
    pub fn input(&self, pressed: impl Fn(KeyCode) -> bool, turn: Quat) -> CharacterInput {
        let look = turn * Vec3::NEG_Z;
        let forward = crate::devices::ahead(turn);
        let walk = crate::devices::walk_direction(self.stick, forward);
        let mut input = CharacterInput {
            move_dir: playlibre_instance::Vec3::new(walk.x, 0.0, walk.z),
            jump: self.jump,
            throttle: self.stick.y,
            steer: self.stick.x,
            // In first person the character faces where the camera looks.
            face: self.first_person.then(|| turn.to_euler(EulerRot::YXZ).0.to_degrees()),
        };
        // Swimming goes where the camera looks: up or down as well.
        let tilt = |input: &mut CharacterInput| {
            let flat = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
            input.move_dir.y = (look.y * flat.dot(forward)).clamp(-1.0, 1.0);
        };
        tilt(&mut input);
        if !self.keys {
            return input;
        }
        // While moving round the GUI the arrow keys are the GUI's.
        let navigating = crate::devices::gui_navigating();
        let pressed = |key: KeyCode| pressed(key) && !(navigating && ARROWS.iter().any(|(k, _)| *k == key));
        // Relative to where the camera looks, flattened onto the ground.
        let right = Vec3::new(-forward.z, 0.0, forward.x);
        let axis = |plus: [KeyCode; 2], minus: [KeyCode; 2]| {
            (plus.iter().any(|k| pressed(*k)) as i32 - minus.iter().any(|k| pressed(*k)) as i32) as f32
        };
        let throttle = axis([KeyCode::KeyW, KeyCode::ArrowUp], [KeyCode::KeyS, KeyCode::ArrowDown]);
        let steer = axis([KeyCode::KeyD, KeyCode::ArrowRight], [KeyCode::KeyA, KeyCode::ArrowLeft]);
        let dir = (forward * throttle + right * steer).normalize_or_zero();
        if dir != Vec3::ZERO {
            input.move_dir = playlibre_instance::Vec3::new(dir.x, 0.0, dir.z);
            tilt(&mut input);
        }
        input.jump |= pressed(KeyCode::Space);
        if throttle != 0.0 {
            input.throttle = throttle;
        }
        if steer != 0.0 {
            input.steer = steer;
        }
        input
    }
}

/// Copies the camera's transform into its global transform straight away
/// (cameras have no parent), instead of waiting for transform propagation.
fn refresh_camera_global(mut rigs: Query<(&Transform, &mut GlobalTransform), With<CameraRig>>) {
    for (transform, mut global) in &mut rigs {
        let fresh = GlobalTransform::from(*transform);
        if *global != fresh {
            *global = fresh;
        }
    }
}

/// What the follow camera follows: the part, its model, where it is, and
/// which way it faces (degrees).
struct Followed {
    root: InstanceId,
    model: Option<InstanceId>,
    position: playlibre_instance::Vec3,
    yaw: f32,
    /// Which way the vehicle being driven faces (degrees), if any.
    driving: Option<f32>,
}

/// How quickly the camera swings round behind a vehicle that turns.
const CHASE_RATE: f32 = 3.0;

/// From `from` to `to` (radians), the short way.
pub(crate) fn nearest_turn(from: f32, to: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (to - from + PI).rem_euclid(TAU) - PI
}

/// The angle `from` eased round towards `to` (radians), the short way.
fn ease_angle(from: f32, to: f32, rate: f32, dt: f32) -> f32 {
    from + nearest_turn(from, to) * (1.0 - (-rate * dt).exp())
}

/// Places a follow camera round `followed`: swung behind a newly followed
/// character, zoom eased, and pulled in front of any wall in the way.
fn place_follow(
    rig: &mut CameraRig,
    transform: &mut Transform,
    tree: &InstanceTree,
    followed: &Followed,
    (locked, closest, farthest): (bool, f32, f32),
    physics: Option<&crate::physics::Physics>,
    dt: f32,
) {
    use crate::camera;
    let zoom = |zoom: f32| {
        if locked {
            camera::MIN_DISTANCE
        } else {
            zoom.clamp(closest.max(camera::MIN_DISTANCE), farthest.max(closest).min(camera::MAX_DISTANCE))
        }
    };
    if rig.following != Some(followed.root) {
        if rig.following.is_none() {
            // Just started playing: start behind, at the usual distance.
            rig.zoom = zoom(camera::START_DISTANCE);
            rig.distance = rig.zoom;
            rig.pitch = if rig.zoom <= camera::FIRST_PERSON { 0.0 } else { camera::START_PITCH };
        }
        rig.yaw = camera::behind(followed.yaw);
        rig.following = Some(followed.root);
        rig.shown = rig.distance;
    }
    rig.zoom = zoom(rig.zoom);
    // Driving: the camera keeps swinging round behind the vehicle, so
    // forward on the keys is always forward on the screen.
    if let Some(yaw) = followed.driving {
        rig.yaw = ease_angle(rig.yaw, camera::behind(yaw), CHASE_RATE, dt);
    }
    rig.distance = camera::ease(rig.distance, rig.zoom, dt);
    let grounded = physics.filter(|p| p.is_grounded(followed.root));
    let was = rig.ground.filter(|(root, _)| *root == followed.root && grounded.is_some()).map(|(_, y)| y);
    let rise_speed = grounded.map_or(0.0, |p| p.velocity(followed.root).y);
    rig.rise = camera::rise(rig.rise, was, followed.position.y, rise_speed, dt);
    rig.ground = grounded.map(|_| (followed.root, followed.position.y));
    let focus = to_bevy(followed.position) + Vec3::Y * (camera::FOCUS_HEIGHT + rig.rise);
    transform.rotation = rig.rotation();
    let back = -transform.forward().as_vec3();
    let free = camera::unblocked(
        tree,
        playlibre_instance::Vec3::new(focus.x, focus.y, focus.z),
        playlibre_instance::Vec3::new(back.x, back.y, back.z),
        rig.distance,
        followed.model,
        physics,
    );
    // Walls cut in at once; once the way has stayed clear the camera eases back out.
    (rig.shown, rig.clear_for) = camera::steady(rig.shown, free, rig.clear_for, dt);
    transform.translation = focus + back * rig.shown;
}

/// What the camera follows when its subject is `subject`: the root part of a
/// humanoid's model, a part itself, or a model's primary (else first) part.
/// `None` for the player's own humanoid, which is followed as usual, and for
/// anything that isn't in the world.
fn subject_followed(
    tree: &InstanceTree,
    subject: InstanceId,
    own_humanoid: Option<InstanceId>,
) -> Option<Followed> {
    if Some(subject) == own_humanoid || tree.is_destroyed(subject).unwrap_or(true) {
        return None;
    }
    let first_part = |model: InstanceId| {
        tree.get_ref(model, Property::PrimaryPart)
            .or_else(|| tree.find_first_child(model, "HumanoidRootPart").ok().flatten())
            .or_else(|| tree.descendants_of_class(model, ClassKind::Part).into_iter().next())
    };
    let mut humanoid = None;
    let (root, model) = match tree.class(subject).ok()? {
        ClassKind::Humanoid => {
            let model = tree.parent(subject).ok().flatten()?;
            humanoid = Some(subject);
            (first_part(model)?, Some(model))
        }
        ClassKind::Model => (first_part(subject)?, Some(subject)),
        class if class.is_physical() && class != ClassKind::Terrain => {
            let model =
                tree.parent(subject).ok().flatten().filter(|m| tree.class(*m) == Ok(ClassKind::Model));
            (subject, model)
        }
        _ => return None,
    };
    if !tree.is_descendant_of(root, tree.workspace()).unwrap_or(false) {
        return None;
    }
    let offset = humanoid.map_or(Default::default(), |h| crate::character::camera_offset(tree, h, root));
    let position = tree.get_vec3(root, Property::Position)? + offset;
    let yaw = crate::character::upright_yaw(tree.get_vec3(root, Property::Orientation).unwrap_or_default());
    Some(Followed { root, model, position, yaw, driving: None })
}

/// Whether the follow camera is in the character's head.
pub fn first_person(rig: &CameraRig) -> bool {
    rig.mode == CameraMode::Follow
        && !rig.scripted
        && rig.following.is_some()
        && rig.zoom <= crate::camera::FIRST_PERSON
}

pub fn lens_reach(distance: f32, fov: f32) -> f32 {
    let usual = 35f32.to_radians().tan();
    distance * (usual / (fov * 0.5).tan().max(1e-3)).max(1.0)
}

fn set_lens(projection: &mut Projection, lens: &Lens, view: &Camera, quality: Option<&GraphicsQuality>) {
    if lens.orthographic {
        let aspect = view.logical_viewport_size().map_or(16.0 / 9.0, |s| s.x / s.y.max(1.0));
        let (w, h) = lens.half_extents(aspect);
        let (width, height) = (w * 2.0, h * 2.0);
        let far = quality.map_or(1000.0, |q| lens_reach(q.view_distance(), 70f32.to_radians()));
        match projection {
            Projection::Orthographic(o) => {
                if !matches!(o.scaling_mode, bevy::camera::ScalingMode::Fixed { width: x, height: y }
                    if (x - width).abs() < 1e-4 && (y - height).abs() < 1e-4)
                {
                    o.scaling_mode = bevy::camera::ScalingMode::Fixed { width, height };
                }
                if o.far != far {
                    o.far = far;
                }
            }
            _ => {
                *projection = Projection::Orthographic(OrthographicProjection {
                    scaling_mode: bevy::camera::ScalingMode::Fixed { width, height },
                    far,
                    ..OrthographicProjection::default_3d()
                });
            }
        }
        return;
    }
    let fov = lens.fov.to_radians();
    let far = |fov| quality.map(|q| lens_reach(q.view_distance(), fov));
    match projection {
        Projection::Perspective(p) => {
            if (p.fov - fov).abs() > 1e-4 {
                p.fov = fov;
                if let Some(far) = far(fov) {
                    p.far = far;
                }
            }
        }
        _ => {
            let mut p = PerspectiveProjection { fov, ..default() };
            if let Some(far) = far(fov) {
                p.far = far;
            }
            *projection = Projection::Perspective(p);
        }
    }
}

/// The workspace camera, which scripts can take over or read, and what it
/// follows: the player's character, or what scripts point it at.
fn camera_and_followed(
    session: &PlaySession,
    tree: &InstanceTree,
    aside: bool,
) -> (Option<InstanceId>, Option<Followed>) {
    let character = session.character();
    let camera = session.camera();
    let subject = camera
        .and_then(|cam| tree.get_ref(cam, Property::CameraSubject))
        .and_then(|subject| subject_followed(tree, subject, character.map(|c| c.humanoid)));
    let own = || {
        let root = session.focus()?;
        if tree.is_destroyed(root).unwrap_or(true) {
            return None;
        }
        let offset =
            character.map_or(Default::default(), |c| crate::character::camera_offset(tree, c.humanoid, root));
        // (Where the root is drawn, between physics ticks.)
        let between = if aside { Default::default() } else { session.physics().shown_offset(tree, root) };
        let position = tree.get_vec3(root, Property::Position)? + offset + between;
        let yaw =
            crate::character::upright_yaw(tree.get_vec3(root, Property::Orientation).unwrap_or_default());
        let driving = character.and_then(|c| {
            tree.descendants_of_class(tree.workspace(), ClassKind::VehicleSeat)
                .into_iter()
                .find(|s| tree.get_ref(*s, Property::Occupant) == Some(c.humanoid))
                .and_then(|s| tree.get_vec3(s, Property::Orientation))
                .map(|o| o.y)
        });
        Some(Followed { root, model: character.map(|c| c.model), position, yaw, driving })
    };
    (camera, subject.or_else(own))
}

/// The view's camera in the game step, where scripts see it.
#[derive(Default)]
pub(crate) struct Eye {
    rig: CameraRig,
    aside: bool,
    asked: Option<f64>,
    limits: (bool, f32, f32),
    told: Option<(playlibre_instance::Vec3, playlibre_instance::Vec3)>,
    /// How far scripts turned the camera before it was placed.
    turned: std::cell::Cell<Vec2>,
}

type CameraPose = (playlibre_instance::Vec3, playlibre_instance::Vec3);

fn camera_pose(tree: &InstanceTree, camera: InstanceId) -> CameraPose {
    let pos = tree.get_vec3(camera, Property::Position).unwrap_or_default();
    (pos, tree.get_vec3(camera, Property::Orientation).unwrap_or_default())
}

fn camera_was_set(told: Option<CameraPose>, (pos, orientation): CameraPose) -> bool {
    told.is_none_or(|(p, o)| {
        (to_bevy(pos) - to_bevy(p)).length() > 1e-3
            || (to_bevy(orientation) - to_bevy(o)).abs().max_element() > 1e-2
    })
}

/// Turns the rig as far as a script turned the camera.
fn turn_with_script(rig: &mut CameraRig, told: Option<CameraPose>, orientation: playlibre_instance::Vec3) {
    if let Some((_, before)) = told {
        let turn = (orientation.y - before.y + 180.0).rem_euclid(360.0) - 180.0;
        let tilt = orientation.x - before.x;
        if turn.is_finite() && tilt.is_finite() {
            rig.yaw += turn.to_radians();
            rig.pitch =
                (rig.pitch + tilt.to_radians()).clamp(-crate::camera::MOST_PITCH, crate::camera::MOST_PITCH);
        }
    } else {
        let (yaw, pitch, _) = crate::physics::orientation_quat(orientation).to_euler(EulerRot::YXZ);
        if yaw.is_finite() && pitch.is_finite() {
            rig.yaw = yaw;
            rig.pitch = pitch.clamp(-crate::camera::MOST_PITCH, crate::camera::MOST_PITCH);
        }
    }
}

/// Tells scripts where the follow camera is.
fn tell_camera(
    tree: &mut InstanceTree,
    camera: InstanceId,
    at: &Transform,
    followed: Option<&Followed>,
) -> CameraPose {
    let (y, x, z) = at.rotation.to_euler(EulerRot::YXZ);
    let round = |r: f32| (r.to_degrees() * 1000.0).round() / 1000.0;
    let t = at.translation;
    let pos = playlibre_instance::Vec3::new(t.x, t.y, t.z);
    let orientation = playlibre_instance::Vec3::new(round(x), round(y), round(z));
    let _ = tree.set(camera, Property::Position, playlibre_instance::PropertyValue::Vec3(pos));
    let _ = tree.set(camera, Property::Orientation, playlibre_instance::PropertyValue::Vec3(orientation));
    let focus = followed.map(|f| {
        let p = f.position;
        playlibre_instance::PropertyValue::Vec3(playlibre_instance::Vec3::new(
            p.x,
            p.y + crate::camera::FOCUS_HEIGHT,
            p.z,
        ))
    });
    let _ = tree.set_extra(camera, playlibre_script::names::CAMERA_FOCUS, focus);
    (pos, orientation)
}

fn is_scriptable(tree: &InstanceTree, camera: InstanceId) -> bool {
    tree.get_enum(camera, Property::CameraType)
        == Some(EnumValue::CameraType(playlibre_instance::CameraType::Scriptable))
}

impl PlaySession {
    /// Places the camera on the character once it has moved, before
    /// RenderStepped.
    pub(crate) fn look(&mut self, dt: f32) {
        if self.shown_elsewhere() {
            return;
        }
        let Some(mut eye) = self.eye.take() else { return };
        self.place_eye(&mut eye, dt);
        self.eye = Some(eye);
    }

    fn place_eye(&mut self, eye: &mut Eye, dt: f32) {
        eye.told = None;
        eye.turned.set(Vec2::ZERO);
        let shared = self.runtime().tree().clone();
        let tree = shared.borrow();
        let (Some(camera), Some(followed)) = camera_and_followed(self, &tree, eye.aside) else { return };
        if is_scriptable(&tree, camera) {
            return;
        }
        let told = eye.rig.told;
        if self.runtime().take_camera_set() {
            let now = camera_pose(&tree, camera);
            if camera_was_set(told, now) {
                let before = Vec2::new(eye.rig.yaw, eye.rig.pitch);
                turn_with_script(&mut eye.rig, told, now.1);
                eye.turned.set(Vec2::new(eye.rig.yaw, eye.rig.pitch) - before);
            }
        }
        if asked_again(&mut eye.asked, self.runtime().clock()) {
            eye.limits = self.runtime().camera_settings();
        }
        let mut at = Transform::default();
        place_follow(&mut eye.rig, &mut at, &tree, &followed, eye.limits, Some(self.physics()), dt);
        drop(tree);
        eye.told = Some(tell_camera(&mut shared.borrow_mut(), camera, &at, Some(&followed)));
    }
}

/// The furthest a script moves a camera that it only shakes.
const SHAKE: f32 = 1.5;

#[allow(clippy::too_many_arguments)]
pub(crate) fn follow_camera(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    quality: Option<Res<GraphicsQuality>>,
    mut asked: Local<(Option<f64>, (bool, f32, f32))>,
    mut rigs: Query<(Entity, &mut CameraRig, &mut Transform, &mut Projection, &Camera)>,
    entities: Res<PartEntities>,
    parts: Query<&Transform, Without<CameraRig>>,
    mut motion: ResMut<crate::between::Motion>,
    mut told_by: Local<Option<Vec3>>,
) {
    let dt = time.delta_secs().min(0.1);
    let session = engine.session.as_ref().map(|s| s.shown());
    let (camera, followed) =
        session.map_or((None, None), |s| camera_and_followed(s, &engine.tree.borrow(), motion.aside));
    let (scripted, lens) = camera.map_or((false, Lens::default()), |cam| {
        let tree = engine.tree.borrow();
        (is_scriptable(&tree, cam), Lens::of(&tree, cam))
    });
    let lens = if engine.is_playing() { lens } else { Lens::default() };
    let limits = match session {
        Some(session) => {
            if asked_again(&mut asked.0, time.elapsed_secs_f64()) {
                asked.1 = session.runtime().camera_settings();
            }
            asked.1
        }
        None => {
            asked.0 = None;
            (false, 0.0, f32::MAX)
        }
    };
    let physics = session.map(|s| s.physics());
    let drawn_root = followed.as_ref().and_then(|f| entities.0.get(&f.root).copied());
    let root = drawn_root.and_then(|e| Some((e, parts.get(e).ok()?.translation)));
    let lag = drawn_root.map_or(Vec3::ZERO, |e| motion.lag(e));
    let followed = followed
        .map(|f| Followed { position: f.position + playlibre_instance::Vec3::new(lag.x, lag.y, lag.z), ..f });
    for (camera_entity, mut rig, mut transform, mut projection, view) in &mut rigs {
        motion.still_camera();
        set_lens(&mut projection, &lens, view, quality.as_deref());
        if engine.is_playing() {
            rig.mode = CameraMode::Follow;
        } else if rig.mode == CameraMode::Follow {
            rig.mode = CameraMode::Fly;
        }
        rig.scripted = rig.mode == CameraMode::Follow && scripted;
        if rig.mode != CameraMode::Follow {
            rig.following = None;
            rig.told = None;
            continue;
        }
        let Some(cam) = camera else {
            if let Some(f) = &followed {
                place_follow(&mut rig, &mut transform, &engine.tree.borrow(), f, limits, physics, dt);
                motion.follow(camera_entity, &transform, root);
            }
            continue;
        };
        let mut tree = engine.tree.borrow_mut();
        let eye = session.and_then(|s| s.eye.as_ref());
        if let Some(turned) = eye.map(|e| e.turned.take()) {
            rig.yaw += turned.x;
            rig.pitch += turned.y;
        }
        let set = (scripted || session.is_some_and(|s| s.camera_moved())).then(|| camera_pose(&tree, cam));
        let told = if scripted { None } else { eye.and_then(|e| e.told).or(rig.told) };
        let changed = set.filter(|now| camera_was_set(told, *now));
        let drawn = *transform;
        if let Some((pos, orientation)) = changed {
            transform.translation = to_bevy(pos);
            transform.rotation = crate::physics::orientation_quat(orientation);
            turn_with_script(&mut rig, told, orientation);
        }
        if changed.is_some() {
            let own = followed
                .as_ref()
                .is_some_and(|f| session.and_then(|s| s.character()).is_some_and(|c| c.root == f.root));
            let shaken = told.is_some_and(|(p, _)| to_bevy(p).distance(transform.translation) < SHAKE);
            let by = told_by.filter(|_| own && shaken);
            motion.scripted_camera(camera_entity, drawn, &mut transform, by);
        }
        if scripted {
            rig.told = None;
            let _ = tree.set_extra(cam, playlibre_script::names::CAMERA_FOCUS, None);
            continue;
        }
        let mut follow = *transform;
        if let Some(f) = &followed {
            place_follow(&mut rig, &mut follow, &tree, f, limits, physics, dt);
        }
        if changed.is_none() {
            *transform = follow;
            motion.follow(camera_entity, &transform, root);
        }
        rig.told = Some(tell_camera(&mut tree, cam, &follow, followed.as_ref()));
        *told_by = root.map(|r| r.1);
    }
}

/// Whether to ask again for something scripts can change that takes a while
/// to ask for: 60 times a second, as often as physics steps, is enough.
fn asked_again(last: &mut Option<f64>, now: f64) -> bool {
    // (A little less, so that a game at 60 frames a second does each frame.)
    let again = last.is_none_or(|last| now < last || now - last > 0.9 / 60.0);
    if again {
        *last = Some(now);
    }
    again
}

/// How faded the player's own character is.
#[derive(Resource, Default, PartialEq)]
struct SelfFade {
    model: Option<InstanceId>,
    fade: f32,
}

/// Fades the player's own body as the camera comes in close, and hides it
/// in first person. Held tools stay.
#[allow(clippy::too_many_arguments)]
fn hide_self_in_first_person(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    rigs: Query<&CameraRig>,
    mut faded: Local<std::collections::HashMap<Entity, (f32, f32)>>,
    mut parts: Query<&mut PartAppearance, crate::clusters::Parts>,
    mut clusters: ResMut<crate::clusters::Clusters>,
    mut changes: ResMut<PartChanges>,
    mut own: ResMut<SelfFade>,
) {
    let shown = rigs
        .iter()
        .filter(|rig| rig.mode == CameraMode::Follow && !rig.scripted && rig.following.is_some())
        .map(|rig| rig.shown)
        .reduce(f32::min);
    let fade = shown.map_or(0.0, crate::camera::self_fade);
    let model = engine.session.as_ref().and_then(|s| s.shown().character()).map(|c| c.model);
    own.set_if_neq(SelfFade { model, fade });
    let wanted: Vec<Entity> = match engine.session.as_ref().and_then(|s| s.shown().character()) {
        Some(c) if fade > 0.0 => {
            let tree = engine.tree.borrow();
            tree.descendants_of_class(c.model, ClassKind::Part)
                .into_iter()
                .filter(|id| {
                    let mut at = tree.parent(*id).ok().flatten();
                    while let Some(a) = at.filter(|a| *a != c.model) {
                        if tree.class(a) == Ok(ClassKind::Tool) {
                            return false;
                        }
                        at = tree.parent(a).ok().flatten();
                    }
                    true
                })
                .filter_map(|id| entities.0.get(&id).copied())
                .collect()
        }
        _ => Vec::new(),
    };
    faded.retain(|entity, (own, put)| {
        if wanted.contains(entity) {
            return true;
        }
        if let Ok(mut appearance) = parts.get_mut(*entity)
            && appearance.transparency == *put
        {
            appearance.transparency = *own;
            changes.note(*entity, part_changes::LOOK);
            clusters.keep_apart(*entity);
        }
        false
    });
    for entity in wanted {
        let Ok(mut appearance) = parts.get_mut(entity) else { continue };
        let own = match faded.get(&entity) {
            Some((own, put)) if appearance.transparency == *put => *own,
            _ => appearance.transparency,
        };
        let put = 1.0 - (1.0 - own) * (1.0 - fade);
        if appearance.transparency != put {
            appearance.transparency = put;
            changes.note(entity, part_changes::LOOK);
            clusters.keep_apart(entity);
        }
        faded.insert(entity, (own, put));
    }
}

const WEB: bool = cfg!(target_arch = "wasm32");
const PUT_BACK: bool = !WEB && !cfg!(target_os = "macos");

const COMPUTER_FPS: f32 = 500.0;
const WEBGL: bool = bevy::pbr::MAX_CASCADES_PER_LIGHT == 1;

/// The most lights drawn with WebGL 2 (see [`GraphicsQuality::lights`]).
const WEB_LIGHTS: usize = 128;

const FEW_CLUSTERS: u32 = 512;

/// In first person the mouse pointer is hidden and held in the middle of
/// the window, so moving the mouse only looks round. Turning the camera
/// with the right button held keeps it where it was.
#[allow(clippy::too_many_arguments)]
fn lock_cursor(
    engine: NonSend<EngineState>,
    capture: Res<InputCapture>,
    turned: Res<Turning>,
    rigs: Query<&CameraRig>,
    mut windows: Query<
        (Entity, &mut Window, &mut bevy::window::CursorOptions),
        With<bevy::window::PrimaryWindow>,
    >,
    mut held_at: Local<Option<Vec2>>,
    mut locked_at: Local<Option<Vec2>>,
) {
    let playing = engine.is_playing() && !capture.keyboard;
    let asked = engine.session.as_ref().map(|s| s.mouse_behavior()).unwrap_or_default();
    let scripted = if playing { asked.lock } else { MouseLock::Free };
    let first = playing && rigs.iter().any(first_person);
    let turning = playing
        && !first
        && scripted == MouseLock::Free
        && turned.0
        && rigs.iter().any(|r| r.mode == CameraMode::Follow);
    for (entity, mut window, mut cursor) in &mut windows {
        if turning && held_at.is_none() {
            *held_at = window.cursor_position();
        }
        if !turning
            && let Some(at) = held_at.take()
            && PUT_BACK
        {
            put_cursor(entity, &mut window, at);
        }
        if scripted != MouseLock::Here {
            *locked_at = None;
        } else if locked_at.is_none() {
            *locked_at = window.cursor_position();
        }
        let lock = window.focused && (first || turning || scripted != MouseLock::Free);
        let mode =
            if lock { bevy::window::CursorGrabMode::Locked } else { bevy::window::CursorGrabMode::None };
        let drawn = CURSOR_DRAWN.load(std::sync::atomic::Ordering::Relaxed);
        let visible = !playing || (asked.shown && !first && !drawn);
        if cursor.grab_mode != mode {
            cursor.grab_mode = mode;
        }
        if cursor.visible != visible {
            cursor.visible = visible;
        }
        if lock && PUT_BACK {
            let middle = Vec2::new(window.width(), window.height()) / 2.0;
            let keep = held_at.or(*locked_at).unwrap_or(middle);
            if window.cursor_position().is_some_and(|at| at.distance(keep) > 1.0) {
                put_cursor(entity, &mut window, keep);
            }
        }
    }
}

fn put_cursor(entity: Entity, window: &mut Mut<Window>, at: Vec2) {
    let physical = at.as_dvec2() * window.scale_factor() as f64;
    bevy::winit::WINIT_WINDOWS.with_borrow(|all| {
        if let Some(real) = all.get_window(entity) {
            let _ = real.set_cursor_position(winit::dpi::PhysicalPosition::new(physical.x, physical.y));
        }
    });
    window.bypass_change_detection().set_physical_cursor_position(Some(physical));
}

/// Links a light entity to the light instance it shows, and how far it
/// has faded in (0 to 1).
#[derive(Component)]
struct LightLink(InstanceId, f32);

/// Seconds a light takes to fade in or out as it comes into or drops out
/// of the lights drawn.
const LIGHT_FADE: f32 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Lamp {
    spot: bool,
    transform: Transform,
    color: Color,
    brightness: f32,
    range: f32,
    angle: f32,
    shadows: bool,
    near: f32,
}

const LAMP_CLASSES: [ClassKind; 3] = [ClassKind::PointLight, ClassKind::SpotLight, ClassKind::SurfaceLight];

fn lamp(tree: &InstanceTree, light: InstanceId, part: Option<InstanceId>, class: ClassKind) -> Option<Lamp> {
    if tree.get_bool(light, Property::Enabled) != Some(true) {
        return None;
    }
    let part = part?;
    let pos = tree.get_vec3(part, Property::Position)?;
    let rotation =
        crate::physics::orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default());
    let c = tree.get_color(light, Property::Color).unwrap_or(playlibre_instance::Color3::WHITE);
    let brightness = tree.get_number(light, Property::Brightness).unwrap_or(1.0).max(0.0) as f32;
    let range = tree.get_number(light, Property::Range).unwrap_or(8.0).max(0.0) as f32;
    if brightness <= 0.0 || range <= 0.0 {
        return None;
    }
    let angle = tree.get_number(light, Property::Angle).unwrap_or(90.0) as f32;
    let size = tree.get_vec3(part, Property::Size).map(to_bevy).unwrap_or(Vec3::ONE).abs();
    let face = match tree.get_enum(light, Property::Face) {
        Some(EnumValue::NormalId(face)) => face,
        _ => NormalId::Front,
    };
    let (normal, up) = match face {
        NormalId::Right => (Vec3::X, Vec3::Y),
        NormalId::Left => (Vec3::NEG_X, Vec3::Y),
        NormalId::Back => (Vec3::Z, Vec3::Y),
        NormalId::Front => (Vec3::NEG_Z, Vec3::Y),
        NormalId::Top => (Vec3::Y, Vec3::NEG_Z),
        NormalId::Bottom => (Vec3::NEG_Y, Vec3::Z),
    };
    let inside = (size.min_element() * 0.45).clamp(0.1, 4.0);
    let (spot, at, near) = match class {
        ClassKind::PointLight => (false, Vec3::ZERO, inside),
        ClassKind::SpotLight => (true, Vec3::ZERO, inside),
        _ => (true, normal * ((size * normal).abs().element_sum() / 2.0), 0.1),
    };
    let transform = Transform::from_translation(to_bevy(pos) + rotation * at)
        .looking_to(rotation * normal, rotation * up);
    let shadows = tree.extra_bool(light, "Shadows") == Some(true);
    Some(Lamp { spot, transform, color: Color::srgb(c.r, c.g, c.b), brightness, range, angle, shadows, near })
}

#[derive(Default)]
struct Lamps {
    tree: usize,
    epochs: (u64, u64),
    read: (usize, usize),
    all: Vec<(InstanceId, Option<InstanceId>, ClassKind, Option<Lamp>)>,
    at: HashMap<InstanceId, Vec<usize>>,
    picked: Option<(Option<Vec3>, Option<Vec3>, usize, f32, usize)>,
    fading: bool,
}

impl Lamps {
    fn refresh(&mut self, tree: &InstanceTree) -> bool {
        let off = playlibre_instance::server_camera(tree);
        let lights = || {
            LAMP_CLASSES.iter().flat_map(|&class| {
                tree.descendants_of_class(tree.workspace(), class)
                    .into_iter()
                    .filter(|id| !playlibre_instance::kept_off(tree, &off, *id))
                    .map(move |id| (id, class))
            })
        };
        let at = std::ptr::from_ref(tree) as usize;
        let (touch_epoch, touched) = tree.touched_since(self.read.0);
        let (move_epoch, moved) = tree.moved_since(self.read.1);
        self.read = (tree.touched_len(), tree.moved_len());
        let epochs = (tree.touched_epoch(), tree.moved_epoch());
        let parent = |id| tree.parent(id).ok().flatten();
        let same = self.tree == at
            && self.epochs == epochs
            && epochs == (touch_epoch, move_epoch)
            && self.all.iter().map(|l| (l.0, l.2)).eq(lights())
            && !moved.iter().any(|id| {
                let mut lamps = self.at.get(id).into_iter().flatten();
                lamps.any(|i| self.all[*i].0 == *id && self.all[*i].1 != parent(*id))
            });
        if !same {
            (self.tree, self.epochs) = (at, epochs);
            self.all.clear();
            self.at.clear();
            for (i, (id, class)) in lights().enumerate() {
                let part = parent(id);
                self.all.push((id, part, class, lamp(tree, id, part, class)));
                self.at.entry(id).or_default().push(i);
                if let Some(part) = part {
                    self.at.entry(part).or_default().push(i);
                }
            }
            return true;
        }
        if self.all.is_empty() {
            return false;
        }
        let mut changed = false;
        for i in touched.iter().chain(moved).filter_map(|id| self.at.get(id)).flatten() {
            let (id, part, class, was) = &mut self.all[*i];
            let now = lamp(tree, *id, *part, *class);
            changed |= *was != now;
            *was = now;
        }
        changed
    }
}

/// Whether a lamp `to` away from the camera lights what is drawn. With
/// `ahead`, a lamp whose light stays behind the camera is left out.
fn lamp_near(to: Vec3, range: f32, reach: f32, ahead: Option<Vec3>) -> bool {
    to.length() < range + reach && ahead.is_none_or(|a| to.dot(a) >= -range)
}

fn lamp_seen(view: &bevy::camera::primitives::Frustum, at: Vec3, range: f32, eye: Vec3) -> bool {
    let radius = range + at.distance(eye) * 0.25;
    view.intersects_sphere(&bevy::camera::primitives::Sphere { center: at.into(), radius }, false)
}

const MERGE_CELL: f32 = 16.0;

fn merge_lamps(wanted: &mut HashMap<InstanceId, Lamp>, eye: Vec3, from: f32) {
    let mut cells: HashMap<(IVec3, bool), Vec<InstanceId>> = HashMap::new();
    for (id, l) in wanted.iter() {
        if l.spot || l.shadows {
            continue;
        }
        let at = l.transform.translation;
        let big = (at / (MERGE_CELL * 2.0)).floor();
        let cell = if ((big + 0.5) * MERGE_CELL * 2.0).distance(eye) >= from * 2.0 {
            (big.as_ivec3(), true)
        } else {
            let small = (at / MERGE_CELL).floor();
            if ((small + 0.5) * MERGE_CELL).distance(eye) < from {
                continue;
            }
            (small.as_ivec3(), false)
        };
        cells.entry(cell).or_default().push(*id);
    }
    for mut ids in cells.into_values().filter(|ids| ids.len() > 1) {
        ids.sort_unstable();
        let lamps: Vec<Lamp> = ids.iter().filter_map(|id| wanted.remove(id)).collect();
        let power = |l: &Lamp| l.brightness * l.range * l.range;
        let total: f32 = lamps.iter().map(power).sum();
        let at = lamps.iter().map(|l| l.transform.translation * power(l)).sum::<Vec3>() / total;
        let colour = lamps.iter().map(|l| l.color.to_linear().to_vec3() * power(l)).sum::<Vec3>() / total;
        let range = lamps.iter().map(|l| l.transform.translation.distance(at) + l.range).fold(0.0, f32::max);
        let near = lamps.iter().map(|l| l.near).fold(f32::MAX, f32::min);
        wanted.insert(
            ids[0],
            Lamp {
                transform: Transform::from_translation(at),
                color: LinearRgba::from_vec3(colour).into(),
                brightness: total / (range * range),
                range,
                near,
                ..lamps[0]
            },
        );
    }
}

/// Puts a Bevy light at every enabled point, spot and surface light inside
/// a part.
#[allow(clippy::too_many_arguments)]
fn sync_lights(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    mut points: Query<(Entity, &mut LightLink, &mut PointLight, &mut Transform), Without<SpotLight>>,
    mut spots: Query<(Entity, &mut LightLink, &mut SpotLight, &mut Transform), Without<PointLight>>,
    cameras: Query<(&GlobalTransform, &bevy::camera::primitives::Frustum), With<CameraRig>>,
    grids: Query<(Entity, Option<&bevy::light::cluster::ClusterConfig>), With<CameraRig>>,
    quality: Res<GraphicsQuality>,
    fog: Res<FogEnd>,
    time: Res<Time>,
    mut dropped: Local<HashSet<InstanceId>>,
    mut lamps: Local<Lamps>,
) {
    let changed = lamps.refresh(&engine.tree.borrow());
    let phone = quality.is_phone();
    let eye = cameras.iter().next().map(|t| t.0.translation());
    let ahead = cameras.iter().next().filter(|_| quality.lean()).map(|t| *t.0.forward());
    let view = cameras.iter().next().filter(|_| quality.lean()).map(|t| *t.1);
    let (most, reach, shadowed) =
        (quality.lights(), quality.light_reach().min(fog.0), quality.light_shadows());
    let picked = lamps.picked.is_some_and(|(at, facing, m, r, s)| {
        let near = match (at, eye) {
            (Some(a), Some(b)) => a.distance_squared(b) < if phone { 4.0 } else { 1.0 },
            (a, b) => a == b,
        };
        let turned = match (facing, ahead) {
            (Some(a), Some(b)) => a.dot(b) < 0.97,
            (a, b) => a.is_some() != b.is_some(),
        };
        near && !turned && m == most && r == reach && s == shadowed
    });
    if picked && !changed && !lamps.fading {
        return;
    }
    lamps.picked = Some((eye, ahead, most, reach, shadowed));
    let step = time.delta_secs() / LIGHT_FADE;
    let was_dropped = std::mem::take(&mut *dropped);
    let mut wanted: HashMap<InstanceId, Lamp> =
        lamps.all.iter().filter_map(|(id, _, _, look)| Some((*id, (*look)?))).collect();
    if let Some(eye) = eye {
        wanted.retain(|id, w| {
            let at = w.transform.translation;
            let keep = lamp_near(at - eye, w.range, reach, ahead)
                && view.is_none_or(|v| lamp_seen(&v, at, w.range, eye));
            if !keep {
                dropped.insert(*id);
            }
            keep
        });
        if let Some(from) = quality.merge_lamps_from() {
            merge_lamps(&mut wanted, eye, from);
        }
    }
    let few = wanted.is_empty() && points.is_empty() && spots.is_empty();
    let coarse = WEBGL || phone;
    for (camera, grid) in &grids {
        use bevy::light::cluster::ClusterConfig;
        let fits = match grid {
            Some(ClusterConfig::Single) => few,
            Some(ClusterConfig::FixedZ { total, .. }) => !few && (*total == FEW_CLUSTERS) == coarse,
            _ => !few && !coarse,
        };
        if !fits {
            let grid = if few {
                ClusterConfig::Single
            } else if coarse {
                ClusterConfig::FixedZ {
                    total: FEW_CLUSTERS,
                    z_slices: 8,
                    z_config: default(),
                    dynamic_resizing: false,
                }
            } else {
                ClusterConfig::default()
            };
            commands.entity(camera).insert(grid);
        }
    }
    let eye_at = eye.unwrap_or(Vec3::ZERO);
    // Lights already shown keep their place against ones only a little
    // nearer, so moving lights don't keep swapping in and out.
    let order = |list: &mut Vec<(InstanceId, Lamp)>, kept: &HashSet<InstanceId>| {
        let far = |id: &InstanceId, l: &Lamp| {
            let d = l.transform.translation.distance(eye_at);
            if kept.contains(id) { d * 0.8 } else { d }
        };
        list.sort_by(|a, b| far(&a.0, &a.1).total_cmp(&far(&b.0, &b.1)));
    };
    if wanted.len() > most {
        let shown: HashSet<InstanceId> =
            points.iter().map(|l| l.1.0).chain(spots.iter().map(|l| l.1.0)).collect();
        let mut near: Vec<_> = wanted.drain().collect();
        order(&mut near, &shown);
        dropped.extend(near.drain(most.min(near.len())..).map(|l| l.0));
        wanted.extend(near);
    }
    let casting: HashSet<InstanceId> = {
        let kept: HashSet<InstanceId> = points
            .iter()
            .filter(|l| l.2.shadow_maps_enabled)
            .map(|l| l.1.0)
            .chain(spots.iter().filter(|l| l.2.shadow_maps_enabled).map(|l| l.1.0))
            .collect();
        let mut asking: Vec<_> = wanted.iter().filter(|(_, l)| l.shadows).map(|(id, l)| (*id, *l)).collect();
        order(&mut asking, &kept);
        asking.into_iter().take(shadowed).map(|l| l.0).collect()
    };
    let mut fading = false;
    // Brightness 1 lights the edge of the range about as much as a dim room.
    let intensity = |brightness: f32, range: f32| brightness * 4_000.0 * range.max(1.0).powi(2);
    let layers = bevy::camera::visibility::RenderLayers::from_layers(&[0, SHADOW_LAYER]);
    for (entity, mut link, mut light, mut transform) in &mut points {
        match wanted.get(&link.0).copied() {
            Some(l @ Lamp { spot: false, .. }) => {
                wanted.remove(&link.0);
                link.1 = (link.1 + step).min(1.0);
                fading |= link.1 < 1.0;
                let i = intensity(l.brightness, l.range) * link.1;
                let shadows = casting.contains(&link.0);
                if light.color != l.color
                    || light.intensity != i
                    || light.range != l.range
                    || light.shadow_maps_enabled != shadows
                    || light.shadow_map_near_z != l.near
                {
                    light.color = l.color;
                    light.intensity = i;
                    light.range = l.range;
                    light.shadow_maps_enabled = shadows;
                    light.shadow_map_near_z = l.near;
                }
                transform.set_if_neq(l.transform);
            }
            _ => {
                let was = link.1;
                link.1 -= step;
                if link.1 <= 0.0 || !dropped.contains(&link.0) {
                    commands.entity(entity).despawn();
                    fading = true;
                } else {
                    light.intensity *= link.1 / was;
                    fading = true;
                }
            }
        }
    }
    for (entity, mut link, mut light, mut transform) in &mut spots {
        match wanted.get(&link.0).copied() {
            Some(l @ Lamp { spot: true, .. }) => {
                wanted.remove(&link.0);
                link.1 = (link.1 + step).min(1.0);
                fading |= link.1 < 1.0;
                let i = intensity(l.brightness, l.range) * link.1;
                let outer = (l.angle / 2.0).to_radians().min(1.5);
                let shadows = casting.contains(&link.0);
                if light.color != l.color
                    || light.intensity != i
                    || light.range != l.range
                    || light.outer_angle != outer
                    || light.shadow_maps_enabled != shadows
                    || light.shadow_map_near_z != l.near
                {
                    light.color = l.color;
                    light.intensity = i;
                    light.range = l.range;
                    light.outer_angle = outer;
                    light.inner_angle = outer * 0.7;
                    light.shadow_maps_enabled = shadows;
                    light.shadow_map_near_z = l.near;
                }
                transform.set_if_neq(l.transform);
            }
            _ => {
                let was = link.1;
                link.1 -= step;
                if link.1 <= 0.0 || !dropped.contains(&link.0) {
                    commands.entity(entity).despawn();
                    fading = true;
                } else {
                    light.intensity *= link.1 / was;
                    fading = true;
                }
            }
        }
    }
    for (id, l) in wanted {
        let first = if was_dropped.contains(&id) { step.min(1.0) } else { 1.0 };
        fading |= first < 1.0;
        let shadows = casting.contains(&id);
        if l.spot {
            let outer = (l.angle / 2.0).to_radians().min(1.5);
            commands.spawn((
                LightLink(id, first),
                l.transform,
                layers.clone(),
                SpotLight {
                    color: l.color,
                    intensity: intensity(l.brightness, l.range) * first,
                    range: l.range,
                    outer_angle: outer,
                    inner_angle: outer * 0.7,
                    shadow_maps_enabled: shadows,
                    shadow_map_near_z: l.near,
                    ..default()
                },
            ));
        } else {
            commands.spawn((
                LightLink(id, first),
                l.transform,
                layers.clone(),
                PointLight {
                    color: l.color,
                    intensity: intensity(l.brightness, l.range) * first,
                    range: l.range,
                    shadow_maps_enabled: shadows,
                    shadow_map_near_z: l.near,
                    ..default()
                },
            ));
        }
    }
    lamps.fading = fading;
}

/// Marks the glowing ball drawn for an explosion.
#[derive(Component)]
struct BlastVisual;

/// Draws each explosion as a growing, fading ball of fire.
/// Links a drawn rope or spring to its constraint.
#[derive(Component)]
struct RopeLink(InstanceId, playlibre_instance::Color3);

/// Draws every visible rope and spring as a thin rod between its attachments.
fn sync_ropes(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    meshes: Option<Res<PartMeshes>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut drawn: Query<(Entity, &mut RopeLink, &mut Transform, &MeshMaterial3d<StandardMaterial>)>,
) {
    let Some(meshes) = meshes else { return };
    let tree = engine.tree.borrow();
    let mut wanted: HashMap<InstanceId, (Transform, playlibre_instance::Color3)> = HashMap::new();
    for class in [ClassKind::RopeConstraint, ClassKind::SpringConstraint, ClassKind::RodConstraint] {
        for id in tree.descendants_of_class(tree.workspace(), class) {
            if tree.get_bool(id, Property::Visible) != Some(true) {
                continue;
            }
            let point = |p| {
                tree.get_ref(id, p)
                    .and_then(|a| crate::movers::attachment_world(&tree, a))
                    .map(|(v, _)| to_bevy(v))
            };
            let (Some(a), Some(b)) = (point(Property::Attachment0), point(Property::Attachment1)) else {
                continue;
            };
            let length = a.distance(b);
            if length < 1e-3 {
                continue;
            }
            let thick = tree.get_number(id, Property::Thickness).unwrap_or(0.1).max(0.02) as f32;
            // The cylinder mesh lies along X.
            let rotation = Quat::from_rotation_arc(Vec3::X, (b - a) / length);
            let transform = Transform::from_translation((a + b) / 2.0)
                .with_rotation(rotation)
                .with_scale(Vec3::new(length, thick, thick));
            let colour =
                tree.get_color(id, Property::Color).unwrap_or(playlibre_instance::Color3::MEDIUM_GREY);
            wanted.insert(id, (transform, colour));
        }
    }
    let material = |c: playlibre_instance::Color3| StandardMaterial {
        base_color: Color::srgb(c.r, c.g, c.b),
        perceptual_roughness: 0.9,
        ..default()
    };
    for (entity, mut link, mut transform, handle) in &mut drawn {
        match wanted.remove(&link.0) {
            Some((t, colour)) => {
                transform.set_if_neq(t);
                if link.1 != colour {
                    link.1 = colour;
                    if let Some(mut m) = materials.get_mut(&handle.0) {
                        m.base_color = Color::srgb(colour.r, colour.g, colour.b);
                    }
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    for (id, (transform, colour)) in wanted {
        commands.spawn((
            RopeLink(id, colour),
            Mesh3d(meshes.cylinder.clone()),
            MeshMaterial3d(materials.add(material(colour))),
            transform,
        ));
    }
}

/// Where a decal on `face` of a part goes: a unit square facing +Z, turned
/// and stretched over that side and lifted just off it. Also returns the
/// side's width and height in studs.
pub fn decal_transform(
    pos: playlibre_instance::Vec3,
    size: playlibre_instance::Vec3,
    orientation: playlibre_instance::Vec3,
    face: NormalId,
) -> (Transform, Vec2) {
    // The side's outward direction, and which way is up on it.
    let (normal, up) = match face {
        NormalId::Right => (Vec3::X, Vec3::Y),
        NormalId::Left => (Vec3::NEG_X, Vec3::Y),
        NormalId::Back => (Vec3::Z, Vec3::Y),
        NormalId::Front => (Vec3::NEG_Z, Vec3::Y),
        NormalId::Top => (Vec3::Y, Vec3::NEG_Z),
        NormalId::Bottom => (Vec3::NEG_Y, Vec3::Z),
    };
    let right = up.cross(normal);
    let size = to_bevy(size);
    let extent = |axis: Vec3| (size * axis).abs().element_sum();
    let (width, height) = (extent(right), extent(up));
    let part = crate::physics::orientation_quat(orientation);
    let lift = extent(normal) / 2.0 + 0.01;
    let transform = Transform::from_translation(to_bevy(pos) + part * (normal * lift))
        .with_rotation(part * Quat::from_mat3(&Mat3::from_cols(right, up, normal)))
        .with_scale(Vec3::new(width, height, 1.0));
    (transform, Vec2::new(width, height))
}

fn clothes_mesh(shape: crate::clothes::Shape) -> Mesh {
    let one = playlibre_instance::Vec3::ONE;
    let (mut positions, mut normals, mut uvs, mut indices) = (vec![], vec![], vec![], vec![]);
    for (face, [u, v, w, h]) in shape.pieces() {
        let (mut side, _) = decal_transform(playlibre_instance::Vec3::ZERO, one, Default::default(), face);
        side.translation = side.translation.normalize() * 0.5;
        let first = positions.len() as u32;
        for (x, y) in [(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0)] {
            positions.push(side.transform_point(Vec3::new(x - 0.5, 0.5 - y, 0.0)).to_array());
            normals.push((side.rotation * Vec3::Z).to_array());
            uvs.push([u + x * w, v + y * h]);
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
    }
    Mesh::new(
        bevy::mesh::PrimitiveTopology::TriangleList,
        bevy::asset::RenderAssetUsages::MAIN_WORLD | bevy::asset::RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(bevy::mesh::Indices::U32(indices))
}

/// Links a drawn decal or texture to its instance, with what its material shows.
#[derive(Component)]
struct DecalLink((InstanceId, u8), DecalLook);

const DECAL_FIRST: f32 = 1.0e5;

pub(crate) type DecalMaterial = bevy::pbr::ExtendedMaterial<StandardMaterial, DecalDepth>;

#[derive(Asset, TypePath, bevy::render::render_resource::AsBindGroup, Debug, Clone)]
#[bind_group_data(DecalDepthKey)]
#[bindless]
pub(crate) struct DecalDepth {
    pub(crate) bias: i32,
    pub(crate) over: bool,
}

#[repr(C)]
#[derive(Eq, PartialEq, Hash, Copy, Clone)]
pub(crate) struct DecalDepthKey {
    bias: i32,
    over: u32,
}

impl From<&DecalDepth> for DecalDepthKey {
    fn from(depth: &DecalDepth) -> Self {
        Self { bias: depth.bias, over: u32::from(depth.over) }
    }
}

impl bevy::pbr::MaterialExtension for DecalDepth {
    fn specialize(
        _pipeline: &bevy::pbr::MaterialExtensionPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        key: bevy::pbr::MaterialExtensionKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.bias.constant = key.bind_group_data.bias;
            if key.bind_group_data.over != 0 {
                depth.depth_compare = Some(bevy::render::render_resource::CompareFunction::Always);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
struct DecalLook {
    picture: String,
    tint: playlibre_instance::Color3,
    transparency: f32,
    /// How many times the picture repeats across and down, for textures.
    tiles: Option<Vec2>,
    /// How far a texture's picture is slid across and down (OffsetStudsU
    /// and OffsetStudsV), in tiles and only the part of a tile that shows.
    shift: Vec2,
    shape: Option<crate::clothes::Shape>,
    /// How far in front of the part it is drawn.
    bias: f32,
    first: bool,
}

/// Loaded pictures for decals (tiling ones repeat at the edges), and one
/// material for every decal that looks the same, so they draw together.
#[derive(Default)]
struct DecalPictures {
    seen: crate::pictures::Seen,
    loads: crate::pictures::Loads<(String, bool)>,
    waiting: FastSet<InstanceId>,
    materials: HashMap<DecalKey, Handle<DecalMaterial>>,
    frame: u32,
    warned: u32,
}

/// A decal's look, rounded to what can be told apart on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DecalKey(AssetId<Image>, [u16; 3], u16, Option<[u32; 2]>, [u16; 2], u8, bool);

impl DecalKey {
    fn of(picture: &Handle<Image>, look: &DecalLook) -> Self {
        let q = |x: f32| (x.clamp(0.0, 1.0) * 1000.0).round() as u16;
        let t = look.tint;
        // Repeats to a sixteenth, as fine as shows.
        let tiles = look.tiles.map(|v| [(v.x * 16.0).round() as u32, (v.y * 16.0).round() as u32]);
        // Slid to a 512th of a tile, finer than a picture's pixels show.
        let shift = [shift_step(look.shift.x), shift_step(look.shift.y)];
        Self(
            picture.id(),
            [q(t.r), q(t.g), q(t.b)],
            q(look.transparency),
            tiles,
            shift,
            look.bias as u8,
            look.first,
        )
    }
}

/// A slide of part of a tile as a whole number of 512ths (0 to 511).
fn shift_step(x: f32) -> u16 {
    ((x.rem_euclid(1.0) * 512.0).round() as u16) % 512
}

/// How far a texture's picture is slid, in tiles: its OffsetStudsU and
/// OffsetStudsV over its tile size, keeping only the part of a tile that
/// shows (a picture slid a whole tile looks the same), so a conveyor that
/// slides its texture a little every frame for hours stays exact.
pub(crate) fn texture_shift(tree: &InstanceTree, id: InstanceId, per: Vec2) -> Vec2 {
    let kept = |name| tree.extra_finite(id, name).unwrap_or(0.0);
    let along = |offset: f64, per: f32| (offset / f64::from(per)).rem_euclid(1.0) as f32;
    Vec2::new(along(kept("OffsetStudsU"), per.x), along(kept("OffsetStudsV"), per.y))
}

/// The picture's place on a texture: repeated `tiles` times and slid by
/// `shift` tiles (the picture moves the way the offset grows).
pub(crate) fn texture_uv(tiles: Vec2, shift: Vec2) -> bevy::math::Affine2 {
    bevy::math::Affine2::from_scale_angle_translation(tiles, 0.0, -shift)
}

/// What [`sync_decals`] remembers between frames, to look again only at
/// the decals whose instance or part changed.
#[derive(Default)]
struct DecalSync {
    tree: usize,
    epoch: u64,
    read: usize,
    structure: u64,
    arranged_epoch: u64,
    arranged: usize,
    fade: (u32, Option<InstanceId>),
    /// Every decal and texture in the workspace.
    ids: Vec<InstanceId>,
    /// Those and the parts they are on, each with which of `ids` to look at
    /// again when it changes.
    watched: FastMap<InstanceId, Vec<u32>>,
    /// The models that clothes are on.
    clothed: FastSet<InstanceId>,
}

impl DecalSync {
    fn decals(tree: &InstanceTree) -> impl Iterator<Item = InstanceId> {
        let off = playlibre_instance::server_camera(tree);
        [ClassKind::Decal, ClassKind::Texture, ClassKind::Shirt, ClassKind::Pants]
            .into_iter()
            .flat_map(|class| tree.descendants_of_class(tree.workspace(), class))
            .chain(
                tree.descendants_of_class(tree.workspace(), ClassKind::Other)
                    .into_iter()
                    .filter(|id| crate::clothes::Layer::of(tree, *id).is_some()),
            )
            .filter(move |id| !playlibre_instance::kept_off(tree, &off, *id))
    }

    /// Finds every decal, and what it is on.
    fn look_for(&mut self, tree: &InstanceTree) {
        self.ids.clear();
        self.ids.extend(Self::decals(tree));
        self.watched.clear();
        self.clothed.clear();
        for (at, &id) in self.ids.iter().enumerate() {
            let at = at as u32;
            self.watched.entry(id).or_default().push(at);
            let Some(on) = tree.parent(id).ok().flatten() else { continue };
            self.watched.entry(on).or_default().push(at);
            // (Clothes are drawn on the parts next to them.)
            if crate::clothes::Layer::of(tree, id).is_some() {
                for beside in tree.children(on).into_iter().flatten() {
                    self.watched.entry(*beside).or_default().push(at);
                }
                self.clothed.insert(on);
            }
        }
    }

    /// Whether decals, or what they are on, came, went or were put somewhere
    /// else. (A busy game does that to other things every frame.)
    fn arranged_again(&self, tree: &InstanceTree) -> bool {
        if self.structure == tree.workspace_structure() {
            return false;
        }
        let (epoch, arranged) = tree.arranged_since(self.arranged);
        epoch != self.arranged_epoch
            || arranged.iter().any(|id| {
                self.watched.contains_key(id)
                    || tree.parent(*id).ok().flatten().is_some_and(|on| self.clothed.contains(&on))
            })
            || !Self::decals(tree).eq(self.ids.iter().copied())
    }
}

/// Draws every decal and texture on the side of its part.
#[allow(clippy::too_many_arguments)]
fn sync_decals(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    meshes: Option<Res<PartMeshes>>,
    mut materials: ResMut<Assets<DecalMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut pictures: Local<DecalPictures>,
    mut editable: ResMut<DrawnImages>,
    mut stream: ResMut<crate::picture_stream::PictureStream>,
    mut sync: Local<DecalSync>,
    mut drawn: Query<(Entity, &mut DecalLink, &mut Transform, &mut MeshMaterial3d<DecalMaterial>)>,
    own: Res<SelfFade>,
) {
    let Some(meshes) = meshes else { return };
    let tree = engine.tree.borrow();

    // Most frames no decal or the part it's on changed: only the ones that
    // did are looked at again (all of them when decals came or went, the
    // pictures or the player's own fading changed, or the tree is new).
    let tree_ptr = std::rc::Rc::as_ptr(&engine.tree) as usize;
    let (epoch, _) = tree.touched_since(sync.read);
    let fade = (own.fade.to_bits(), own.model);
    let forget = pictures.seen.check();
    let arrived = {
        let stream = &mut *stream;
        pictures.loads.poll(&mut images, |(name, _), handle, image, full| {
            stream.add(handle.id(), name, image.sampler.clone(), image, full);
        })
    };
    pictures.frame = pictures.frame.wrapping_add(1);
    let low = crate::memory_low();
    if pictures.frame.is_multiple_of(300) || pictures.warned != low {
        let passes = if pictures.warned == low { 1 } else { 2 };
        pictures.warned = low;
        for _ in 0..passes {
            pictures.loads.forget_unused();
            pictures.materials.retain(|_, h| in_use(h));
        }
    }
    let full = sync.tree != tree_ptr
        || sync.epoch != epoch
        || tree.touched_len() < sync.read
        || sync.arranged_again(&tree)
        || sync.fade != fade
        || forget != crate::pictures::Forget::Nothing;
    // Which decals to look at.
    let mut due: Vec<u32> = Vec::new();
    if full {
        pictures.waiting.clear();
    } else {
        let (_, touched) = tree.touched_since(sync.read);
        due.extend(touched.iter().filter_map(|id| sync.watched.get(id)).flatten());
        if arrived {
            due.extend(pictures.waiting.drain().filter_map(|id| sync.watched.get(&id)).flatten());
        }
        due.sort_unstable();
        due.dedup();
    }
    sync.read = tree.touched_len();
    sync.arranged = tree.arranged_len();
    sync.structure = tree.workspace_structure();
    if !full && due.is_empty() {
        return;
    }
    if full {
        sync.tree = tree_ptr;
        sync.epoch = tree.touched_epoch();
        sync.arranged_epoch = tree.arranged_epoch();
        sync.fade = fade;
        sync.look_for(&tree);
        due.extend(0..sync.ids.len() as u32);
    }

    let see_through = |part: InstanceId| {
        matches!(
            tree.get_enum(part, Property::Material),
            Some(EnumValue::Material(Material::Glass | Material::ForceField))
        )
    };
    let faded = |part: InstanceId| {
        let Some(model) = own.model else { return false };
        let mut at = tree.parent(part).ok().flatten();
        while let Some(a) = at {
            if a == model {
                return true;
            }
            if tree.class(a) == Ok(ClassKind::Tool) {
                return false;
            }
            at = tree.parent(a).ok().flatten();
        }
        false
    };
    // Each decal looked at, and how it should be drawn (None: not at all).
    let mut wanted: FastMap<(InstanceId, u8), Option<(Transform, DecalLook)>> = FastMap::default();
    for id in due.into_iter().map(|at| sync.ids[at as usize]) {
        let part = tree.parent(id).ok().flatten();
        if let Some(layer) = crate::clothes::Layer::of(&tree, id) {
            // Clothes: their picture cut up over the model's body parts.
            let Some(model) = part else { continue };
            let limbs: Vec<(crate::clothes::Limb, InstanceId)> = crate::clothes::Limb::ALL
                .into_iter()
                .filter_map(|l| Some((l, tree.find_first_child(model, l.name()).ok().flatten()?)))
                .filter(|(_, p)| tree.class(*p).is_ok_and(|c| c.is_physical()))
                .collect();
            let picture = layer.picture(&tree, id);
            let tint = crate::clothes::Layer::tint(&tree, id);
            for (limb, p) in limbs {
                let Some(shape) = crate::clothes::Shape::of(layer, limb) else { continue };
                let look = (|| {
                    let picture = picture.clone()?;
                    let mut transparency = tree.get_number(p, Property::Transparency).unwrap_or(0.0) as f32;
                    if transparency >= 0.999 {
                        return None;
                    }
                    if own.fade > 0.0 && faded(p) {
                        transparency = 1.0 - (1.0 - transparency) * (1.0 - own.fade);
                    }
                    let (pos, size) =
                        (tree.get_vec3(p, Property::Position)?, tree.get_vec3(p, Property::Size)?);
                    let orientation = tree.get_vec3(p, Property::Orientation).unwrap_or_default();
                    let transform = Transform::from_translation(to_bevy(pos))
                        .with_rotation(crate::physics::orientation_quat(orientation))
                        .with_scale(to_bevy(size) + Vec3::splat(0.02));
                    let look = DecalLook {
                        picture,
                        tint,
                        transparency,
                        tiles: None,
                        shift: Vec2::ZERO,
                        shape: Some(shape),
                        bias: layer.depth_bias(),
                        first: transparency < 0.01 && !see_through(p),
                    };
                    Some((transform, look))
                })();
                wanted.insert((id, limb as u8), look);
            }
            continue;
        }
        let look = (|| {
            let part = part.filter(|p| tree.class(*p).is_ok_and(|c| c.is_physical()))?;
            let (pos, size) =
                (tree.get_vec3(part, Property::Position)?, tree.get_vec3(part, Property::Size)?);
            let face = match tree.get_enum(id, Property::Face) {
                Some(EnumValue::NormalId(face)) => face,
                _ => NormalId::Front,
            };
            let orientation = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
            let size = drawn_size(&tree, part, size);
            let (transform, extent) = decal_transform(pos, size, orientation, face);
            let per = |p| (tree.get_number(id, p).unwrap_or(2.0) as f32).max(0.01);
            let per = Vec2::new(per(Property::StudsPerTileU), per(Property::StudsPerTileV));
            let texture = tree.class(id) == Ok(ClassKind::Texture);
            let tiles = texture.then(|| extent / per);
            let shift = if texture { texture_shift(&tree, id, per) } else { Vec2::ZERO };
            let mut transparency = tree.get_number(id, Property::Transparency).unwrap_or(0.0) as f32;
            let faded = own.fade > 0.0 && faded(part);
            if faded {
                transparency = 1.0 - (1.0 - transparency) * (1.0 - own.fade);
            }
            let first = !faded
                && tree.get_number(part, Property::Transparency).unwrap_or(0.0) < 0.01
                && !see_through(part);
            let picture = tree.get_string(id, Property::Texture).unwrap_or_default();
            let picture = picture.trim();
            if picture.is_empty() || transparency >= 0.999 {
                return None;
            }
            let look = DecalLook {
                picture: picture.to_owned(),
                tint: tree.get_color(id, Property::DecalColor).unwrap_or(playlibre_instance::Color3::WHITE),
                transparency,
                tiles,
                shift,
                shape: None,
                bias: 1.0,
                first,
            };
            Some((transform, look))
        })();
        wanted.insert((id, 0), look);
    }
    drop(tree);

    if forget == crate::pictures::Forget::All {
        pictures.materials.clear();
    }
    pictures.loads.forget(forget);
    let pictures = &mut *pictures;
    let mut waiting = Vec::new();
    let mut material_for = |look: &DecalLook| -> crate::pictures::Got<Handle<DecalMaterial>> {
        use crate::pictures::Got;
        let key = (look.picture.clone(), look.tiles.is_some());
        let picture = if look.picture.starts_with(playlibre_script::drawn::PREFIX) {
            match editable.get(&look.picture, &mut images) {
                Some(p) => p,
                None => return Got::Missing,
            }
        } else {
            let (name, repeat) = key.clone();
            match pictures
                .loads
                .get(&key, crate::picture_stream::load_start(name, crate::pictures::sharp_sampler(repeat)))
            {
                Got::Ready(p) => p,
                Got::Missing => return Got::Missing,
                Got::Loading => return Got::Loading,
            }
        };
        let handle = pictures.materials.entry(DecalKey::of(&picture, look)).or_insert_with(|| {
            let t = look.tint;
            let base = StandardMaterial {
                base_color: Color::srgba(t.r, t.g, t.b, (1.0 - look.transparency).clamp(0.0, 1.0)),
                base_color_texture: Some(picture),
                alpha_mode: AlphaMode::Blend,
                perceptual_roughness: 0.8,
                uv_transform: match look.tiles {
                    Some(tiles) => texture_uv(
                        tiles,
                        Vec2::new(shift_step(look.shift.x) as f32, shift_step(look.shift.y) as f32) / 512.0,
                    ),
                    None => bevy::math::Affine2::IDENTITY,
                },
                depth_bias: if look.first { look.bias - DECAL_FIRST } else { look.bias },
                ..default()
            };
            // Drawn over the part's own side rather than fighting it.
            materials
                .add(DecalMaterial { base, extension: DecalDepth { bias: look.bias as i32, over: false } })
        });
        Got::Ready(handle.clone())
    };
    for (entity, mut link, mut transform, mut handle) in &mut drawn {
        let Some(now) = wanted.remove(&link.0) else {
            if full {
                commands.entity(entity).despawn();
            }
            continue;
        };
        match now {
            Some((t, look)) => {
                transform.set_if_neq(t);
                if link.1 != look {
                    match material_for(&look) {
                        crate::pictures::Got::Ready(material) => {
                            if handle.0 != material {
                                handle.0 = material;
                            }
                            link.1 = look;
                        }
                        crate::pictures::Got::Missing => commands.entity(entity).despawn(),
                        crate::pictures::Got::Loading => waiting.push(link.0.0),
                    }
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    let mut spawned = Vec::new();
    for (id, now) in wanted {
        let Some((transform, look)) = now else { continue };
        let material = match material_for(&look) {
            crate::pictures::Got::Ready(material) => material,
            crate::pictures::Got::Missing => continue,
            crate::pictures::Got::Loading => {
                waiting.push(id.0);
                continue;
            }
        };
        spawned.push(material.id());
        commands.spawn((
            Mesh3d(look.shape.map_or(&meshes.quad, |s| &meshes.clothes[s as usize]).clone()),
            DecalLink(id, look),
            MeshMaterial3d(material),
            transform,
            bevy::light::NotShadowCaster,
        ));
    }
    pictures.waiting.extend(waiting);
    // Looks no decal shows any more (one that faded out bit by bit made a
    // look for every step) are let go once there are many of them.
    let count = drawn.iter().len() + spawned.len();
    if pictures.materials.len() > 2 * count + 64 {
        let used: FastSet<AssetId<DecalMaterial>> =
            drawn.iter().map(|(_, _, _, m)| m.0.id()).chain(spawned).collect();
        pictures.materials.retain(|_, m| used.contains(&m.id()));
    }
}

fn draw_blasts(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    meshes: Option<Res<PartMeshes>>,
    quality: Option<Res<GraphicsQuality>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut visuals: Query<(&mut Transform, &mut Visibility), With<BlastVisual>>,
    mut pool: Local<Vec<(Entity, Handle<StandardMaterial>)>>,
) {
    let blasts = match (engine.session.as_ref().map(|s| s.shown()), meshes.as_ref()) {
        (Some(session), Some(_)) => session.blasts(),
        _ => &[],
    };
    let most = if quality.as_ref().is_some_and(|q| q.lean()) { LEAN_BLASTS } else { usize::MAX };
    let blasts = &blasts[blasts.len().saturating_sub(most)..];
    for (i, blast) in blasts.iter().enumerate() {
        let t = (blast.age / crate::session::BLAST_TIME).clamp(0.0, 1.0);
        let size = blast.radius.max(0.5) * 2.0 * (0.3 + 0.7 * t.sqrt());
        let alpha = (1.0 - t) * 0.85;
        let colour = Color::srgba(1.0, 0.55, 0.1, alpha);
        let emissive = LinearRgba::rgb(6.0 * (1.0 - t), 2.5 * (1.0 - t), 0.3);
        let place = Transform::from_translation(to_bevy(blast.position)).with_scale(Vec3::splat(size));
        if let Some((entity, material)) = pool.get(i)
            && let Ok((mut transform, mut visibility)) = visuals.get_mut(*entity)
        {
            transform.set_if_neq(place);
            visibility.set_if_neq(Visibility::Inherited);
            if let Some(mut m) = materials.get_mut(material) {
                m.base_color = colour;
                m.emissive = emissive;
            }
            continue;
        }
        let Some(meshes) = meshes.as_ref() else { break };
        let material = materials.add(StandardMaterial {
            base_color: colour,
            emissive,
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        });
        let entity = commands
            .spawn((
                BlastVisual,
                Mesh3d(meshes.ball.clone()),
                MeshMaterial3d(material.clone()),
                place,
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
            ))
            .id();
        if i < pool.len() {
            pool[i] = (entity, material);
        } else {
            pool.push((entity, material));
        }
    }
    for (entity, _) in pool.iter().skip(blasts.len()) {
        if let Ok((_, mut visibility)) = visuals.get_mut(*entity) {
            visibility.set_if_neq(Visibility::Hidden);
        }
    }
}

const LEAN_BLASTS: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::Vec3 as V;

    /// A character a game builds itself has a 2 by 1 by 1 head with a head
    /// mesh in it, scaled 1.25: it's drawn as big as a player's head, not
    /// as a block twice as wide. A smaller one (a scaled model) is smaller.
    #[test]
    fn head_meshes_draw_like_player_heads() {
        let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run(
            "npc",
            r#"
            local function head(name, scale)
                local p = Instance.new("Part")
                p.Name = name
                p.Size = Vector3.new(2, 1, 1)
                local m = Instance.new("SpecialMesh")
                m.MeshType = Enum.MeshType.Head
                m.Scale = Vector3.new(scale, scale, scale)
                m.Parent = p
                p.Parent = workspace
            end
            head("Big", 1.25)
            head("Small", 1)
            local ball = Instance.new("Part")
            ball.Name = "Ball"
            ball.Size = Vector3.new(2, 1, 1)
            local m = Instance.new("SpecialMesh")
            m.MeshType = Enum.MeshType.Sphere
            m.Parent = ball
            ball.Parent = workspace
            "#,
        )
        .unwrap();
        let tree = rt.tree().borrow();
        let ws = tree.workspace();
        let part = |n| tree.find_first_child(ws, n).unwrap().unwrap();
        let size = |n| drawn_size(&tree, part(n), tree.get_vec3(part(n), Property::Size).unwrap());
        assert_eq!(size("Big"), playlibre_avatar::HEAD_SIZE);
        assert!((size("Small").x - playlibre_avatar::HEAD_SIZE.x * 0.8).abs() < 1e-4);
        assert_eq!(size("Ball"), V::new(2.0, 1.0, 1.0));
        assert_eq!(mesh_look(&tree, part("Ball")).unwrap().kind, "Sphere");
    }

    /// A conveyor's texture slides as its script moves OffsetStudsU and
    /// OffsetStudsV, by the part of a tile that shows.
    #[test]
    fn scripts_slide_textures() {
        let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run(
            "belt",
            r#"
            local p = Instance.new("Part")
            p.Size = Vector3.new(4, 1, 20)
            p.Parent = workspace
            local t = Instance.new("Texture")
            t.Name = "Belt"
            t.StudsPerTileU = 4
            t.StudsPerTileV = 2
            t.Parent = p
            for _ = 1, 25 do
                t.OffsetStudsV += 0.1
            end
            t.OffsetStudsU = -1
            "#,
        )
        .unwrap();
        let tree = rt.tree().borrow();
        let part = tree
            .children(tree.workspace())
            .unwrap()
            .iter()
            .copied()
            .find(|c| tree.class(*c) == Ok(ClassKind::Part))
            .unwrap();
        let texture = tree.find_first_child(part, "Belt").unwrap().unwrap();
        let shift = texture_shift(&tree, texture, Vec2::new(4.0, 2.0));
        // 2.5 studs of 2-stud tiles is a quarter tile on; -1 of 4 is three quarters.
        assert!((shift.y - 0.25).abs() < 1e-4, "{shift}");
        assert!((shift.x - 0.75).abs() < 1e-4, "{shift}");
        // The picture moves the way the offset grows: a point a quarter tile
        // further on shows what the start of the tile did.
        let uv = texture_uv(Vec2::new(1.0, 5.0), shift);
        assert!(uv.transform_point2(Vec2::new(0.75, 0.05)).abs_diff_eq(Vec2::new(0.0, 0.0), 1e-4));
        assert_eq!(shift_step(1.0), 0);
        assert_eq!(shift_step(-0.25), 384);
    }

    #[test]
    fn the_follow_camera_turns_while_a_script_rewrites_it() {
        let mut tree = InstanceTree::new();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(floor, Some(tree.workspace())).unwrap();
        tree.set(floor, Property::Size, playlibre_instance::PropertyValue::Vec3(V::new(100.0, 1.0, 100.0)))
            .unwrap();
        tree.set(floor, Property::Position, playlibre_instance::PropertyValue::Vec3(V::new(0.0, -0.5, 0.0)))
            .unwrap();
        tree.set(floor, Property::Anchored, playlibre_instance::PropertyValue::Bool(true)).unwrap();
        let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
        let script = tree.create(ClassKind::LocalScript, "Shake").unwrap();
        tree.set_parent(script, Some(starter)).unwrap();
        let source = r#"
            game:GetService("RunService"):BindToRenderStep("Shake", Enum.RenderPriority.Camera.Value + 6, function()
                local cam = workspace.CurrentCamera
                cam.CFrame = cam.CFrame * CFrame.identity
            end)
        "#;
        tree.set(script, Property::Source, playlibre_instance::PropertyValue::String(source.into())).unwrap();
        let shared: SharedTree = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session = PlaySession::start(shared.clone(), true).unwrap();
        session.load_characters_now();
        fn step(mut engine: NonSendMut<EngineState>) {
            engine.session.as_mut().unwrap().step(1.0 / 60.0, CharacterInput::default());
        }
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_non_send(EngineState { session: Some(session), ..EngineState::new(InstanceTree::new()) })
            .init_resource::<PartEntities>()
            .init_resource::<crate::between::Motion>()
            .add_systems(Update, (step, follow_camera).chain());
        app.world_mut().non_send_mut::<EngineState>().tree = shared;
        let cam = app
            .world_mut()
            .spawn((CameraRig::default(), Transform::default(), Projection::default(), Camera::default()))
            .id();
        for _ in 0..10 {
            app.update();
        }
        assert!(app.world().non_send::<EngineState>().session.as_ref().unwrap().camera_moved());
        let before = app.world().get::<CameraRig>(cam).unwrap().yaw;
        for _ in 0..10 {
            app.world_mut().get_mut::<CameraRig>(cam).unwrap().yaw += 0.05;
            app.update();
        }
        let after = app.world().get::<CameraRig>(cam).unwrap().yaw;
        assert!((after - before - 0.5).abs() < 0.01, "{before} {after}");
    }

    #[test]
    fn the_follow_camera_keeps_its_focus_on_the_character() {
        let mut tree = InstanceTree::new();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(floor, Some(tree.workspace())).unwrap();
        tree.set(floor, Property::Size, playlibre_instance::PropertyValue::Vec3(V::new(100.0, 1.0, 100.0)))
            .unwrap();
        tree.set(floor, Property::Position, playlibre_instance::PropertyValue::Vec3(V::new(0.0, -0.5, 0.0)))
            .unwrap();
        tree.set(floor, Property::Anchored, playlibre_instance::PropertyValue::Bool(true)).unwrap();
        let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
        let script = tree.create(ClassKind::LocalScript, "Look").unwrap();
        tree.set_parent(script, Some(starter)).unwrap();
        let source = r#"
            local cam = workspace.CurrentCamera
            cam.Focus = CFrame.new(500, 0, 500)
            game:GetService("RunService"):BindToRenderStep("Look", Enum.RenderPriority.Camera.Value - 3, function()
                workspace:SetAttribute("Focus", cam.Focus.Position)
            end)
        "#;
        tree.set(script, Property::Source, playlibre_instance::PropertyValue::String(source.into())).unwrap();
        let shared: SharedTree = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session = PlaySession::start(shared.clone(), true).unwrap();
        session.load_characters_now();
        fn step(mut engine: NonSendMut<EngineState>) {
            engine.session.as_mut().unwrap().step(1.0 / 60.0, CharacterInput::default());
        }
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_non_send(EngineState { session: Some(session), ..EngineState::new(InstanceTree::new()) })
            .init_resource::<PartEntities>()
            .init_resource::<crate::between::Motion>()
            .add_systems(Update, (step, follow_camera).chain());
        app.world_mut().non_send_mut::<EngineState>().tree = shared.clone();
        app.world_mut().spawn((
            CameraRig::default(),
            Transform::default(),
            Projection::default(),
            Camera::default(),
        ));
        for _ in 0..10 {
            app.update();
        }
        let tree = shared.borrow();
        let focus = tree.get_attribute(tree.workspace(), "Focus").unwrap();
        let Some(playlibre_instance::PropertyValue::Vec3(focus)) = focus else { panic!("{focus:?}") };
        assert!(focus.x.abs() < 5.0 && focus.z.abs() < 5.0 && focus.y > 1.0, "{focus:?}");
    }

    #[test]
    fn a_key_let_go_within_the_frame_still_counts() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(floor, Some(ws)).unwrap();
        let mut engine = EngineState::new(tree);
        engine.session = Some(PlaySession::start(engine.tree.clone(), true).unwrap());
        let mut app = App::new();
        app.insert_non_send(engine)
            .init_resource::<InputCapture>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<crate::devices::PadsInMenu>()
            .init_resource::<crate::devices::VirtualInput>()
            .init_resource::<PlayInput>()
            .init_resource::<Walking>()
            .add_systems(Update, play_input);
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in [KeyCode::Space, KeyCode::KeyW] {
            keys.press(key);
            keys.release(key);
        }
        app.update();
        let input = app.world().resource::<PlayInput>().0;
        assert!(input.jump && input.move_dir.z < -0.9, "{input:?}");
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().clear();
        app.update();
        assert_eq!(app.world().resource::<PlayInput>().0, CharacterInput::default());
    }

    #[test]
    fn a_scripted_camera_is_never_first_person() {
        let mut rig =
            CameraRig { mode: CameraMode::Follow, zoom: crate::camera::FIRST_PERSON, ..Default::default() };
        rig.following = Some(InstanceTree::new().workspace());
        assert!(first_person(&rig));
        rig.scripted = true;
        assert!(!first_person(&rig));
    }

    /// A new sky shine is only shown once its pictures have had a few frames
    /// to reach the graphics card; until then the old one stays.
    #[test]
    fn the_sky_shine_waits_before_it_swaps() {
        #[derive(Resource)]
        struct Sky(Color, f32);
        fn shine(
            sky: Res<Sky>,
            mut images: ResMut<Assets<Image>>,
            mut commands: Commands,
            mut cameras: Query<(Entity, Option<&mut bevy::light::EnvironmentMapLight>), With<CameraRig>>,
            mut reflected: Local<Reflection>,
        ) {
            let look = DayLight { zenith: sky.0, horizon: sky.0, ..sky_at(12.0, 2.0) };
            reflected.update(&mut images, &mut commands, &mut cameras, &look, sky.1);
        }
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .insert_resource(Sky(Color::srgb(0.4, 0.6, 0.9), 100.0))
            .add_systems(Update, shine);
        let camera = app.world_mut().spawn(CameraRig::default()).id();
        let map = |app: &App| {
            app.world()
                .get::<bevy::light::EnvironmentMapLight>(camera)
                .map(|m| (m.specular_map.id(), m.intensity))
        };
        app.update();
        let first = map(&app).expect("a camera with none takes one at once");
        // Only the strength changes: the same pictures, stronger.
        app.world_mut().resource_mut::<Sky>().1 = 150.0;
        app.update();
        assert_eq!(map(&app), Some((first.0, 150.0)));
        // A sky too close to tell apart makes nothing new.
        app.world_mut().resource_mut::<Sky>().0 = Color::srgb(0.4005, 0.6, 0.9);
        app.update();
        assert_eq!(map(&app).unwrap().0, first.0);
        // A new colour: the old pictures stay for a few frames, then swap.
        app.world_mut().resource_mut::<Sky>().0 = Color::srgb(0.5, 0.6, 0.9);
        for _ in 1..Reflection::SETTLE {
            app.update();
            assert_eq!(map(&app).unwrap().0, first.0);
        }
        app.update();
        let swapped = map(&app).unwrap();
        assert_ne!(swapped.0, first.0);
        assert_eq!(swapped.1, 150.0);
        // And it stays put while the sky does.
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(map(&app).unwrap().0, swapped.0);
    }

    #[test]
    fn the_camera_follows_its_subject() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let car = tree.create(ClassKind::Model, "Car").unwrap();
        tree.set_parent(car, Some(ws)).unwrap();
        let body = tree.create(ClassKind::Part, "Body").unwrap();
        tree.set_parent(body, Some(car)).unwrap();
        tree.set(body, Property::Position, playlibre_instance::PropertyValue::Vec3(V::new(5.0, 1.0, 2.0)))
            .unwrap();
        let npc = tree.create(ClassKind::Model, "Npc").unwrap();
        tree.set_parent(npc, Some(ws)).unwrap();
        let root = tree.create(ClassKind::Part, "HumanoidRootPart").unwrap();
        tree.set_parent(root, Some(npc)).unwrap();
        let humanoid = tree.create(ClassKind::Humanoid, "Humanoid").unwrap();
        tree.set_parent(humanoid, Some(npc)).unwrap();
        let stored = tree.create(ClassKind::Part, "Stored").unwrap();

        let f = subject_followed(&tree, body, None).unwrap();
        assert_eq!((f.root, f.model), (body, Some(car)));
        assert_eq!(f.position, V::new(5.0, 1.0, 2.0));
        assert_eq!(subject_followed(&tree, car, None).unwrap().root, body);
        let f = subject_followed(&tree, humanoid, None).unwrap();
        assert_eq!((f.root, f.model), (root, Some(npc)));
        // The player's own humanoid is followed the usual way, and nothing
        // outside the world is followed at all.
        assert!(subject_followed(&tree, humanoid, Some(humanoid)).is_none());
        assert!(subject_followed(&tree, stored, None).is_none());
    }

    #[test]
    fn textures_lie_the_same_way_on_every_side() {
        use bevy::mesh::VertexAttributeValues;
        let size = Vec3::new(40.0, 12.0, 2.0);
        for mesh in [block_mesh(), wedge_mesh()] {
            let Some(VertexAttributeValues::Float32x3(places)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!()
            };
            let Some(VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
            else {
                panic!()
            };
            let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0) else {
                panic!()
            };
            let list: Vec<usize> = mesh.indices().unwrap().iter().collect();
            for t in list.as_chunks::<3>().0 {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    let studs = ((Vec3::from(places[a]) - Vec3::from(places[b])) * size).length();
                    let drawn =
                        (Vec2::from(uvs[a]) - Vec2::from(uvs[b])) * face_size(size, Vec3::from(normals[a]));
                    assert!((studs - drawn.length()).abs() < 1e-3, "{studs} {drawn}");
                }
            }
        }
    }

    #[test]
    fn automatic_never_draws_fewer_pixels_on_a_computer() {
        for start in 1..=GraphicsQuality::MAX {
            let mut q = GraphicsQuality::new(true, start);
            for dt in [0.2, 1.0 / 120.0, 0.05] {
                for _ in 0..3000 {
                    q.frame(dt);
                    assert_eq!((q.render_share(), q.render_density()), (1.0, None));
                }
            }
        }
        let mut weak = GraphicsQuality::default();
        weak.weak_card();
        assert_eq!(weak.render_share(), 1.0);
        assert_eq!(GraphicsQuality::new(false, 1).render_share(), 1.0);
        let mut cpu = GraphicsQuality::default();
        cpu.software();
        for _ in 0..30_000 {
            cpu.frame(1.0 / 120.0);
        }
        assert_eq!((cpu.level, cpu.render_share()), (1, 0.5));
    }

    #[test]
    fn browsers_drop_to_fewer_pixels() {
        let mut q = GraphicsQuality::default().browser();
        assert_eq!(q.level, 4);
        for _ in 0..(20 * 30) {
            q.frame(1.0 / 20.0);
        }
        assert_eq!(q.level, 1);
        assert_eq!((q.render_share(), q.render_density()), (0.5, Some(1.0)));
        assert_eq!(GraphicsQuality::new(false, 4).browser().render_density(), Some(1.25));
        assert_eq!(GraphicsQuality::new(false, 4).render_density(), None);
        q.set(true, 6);
        assert!(q.browser);
        let mut fixed = GraphicsQuality::new(false, 10).browser();
        assert_eq!(fixed.level, 10);
        fixed.frame(1.0 / 5.0);
        assert_eq!(fixed.level, 10);
        let mut fast = GraphicsQuality::default().browser();
        for _ in 0..(120 * 60) {
            fast.frame(1.0 / 60.0);
        }
        assert!(fast.level > 4);
    }

    #[test]
    fn browsers_draw_leaner_below_level_8() {
        let q = GraphicsQuality::new(false, 5).browser();
        let pc = GraphicsQuality::new(false, 5);
        assert!(q.lean() && !pc.lean());
        assert_eq!(q.light_reach(), 300.0);
        assert_eq!(q.particle_budget(), Some(2000));
        assert!(q.small_colours() && !pc.small_colours());
        assert!(q.detail_pixels() > pc.detail_pixels());
        assert!(q.view_distance() < pc.view_distance());
        assert!(q.view_distance() > GraphicsQuality::new(false, 5).phone().view_distance());
        assert!(q.far_detail().1 < pc.far_detail().1);
        assert_eq!((q.shadow_detail(), q.shadow_distance()), ((1, 1024), 100.0));
        let mid = GraphicsQuality::new(false, 7).browser();
        assert_eq!((mid.shadow_detail(), mid.shadow_distance()), ((1, 2048), 150.0));
        assert_eq!(mid.shadow_filter(), bevy::light::ShadowFilteringMethod::Hardware2x2);
        assert!(q.blob_shadows() && !pc.blob_shadows() && !mid.blob_shadows());
        assert!(!GraphicsQuality::new(false, 5).browser().phone().blob_shadows());
        let good = GraphicsQuality::new(false, 10).browser();
        assert!(good.smoothing() && !good.msaa() && !good.smaa());
        let good = GraphicsQuality::new(false, 8).browser();
        assert_eq!(good.particles_each(), 400);
        assert_eq!(good.smallest_caster(), 0.0);
        assert!(!good.small_colours());
    }

    #[test]
    fn slow_phones_draw_fewer_pixels_than_points_at_the_lowest_level() {
        let mut q = GraphicsQuality::new(true, 1).phone();
        assert_eq!(q.render_density(), Some(1.0));
        for _ in 0..600 {
            q.frame(0.2);
        }
        assert_eq!(q.level, 1);
        assert_eq!(q.render_density(), Some(0.7));
        for _ in 0..40000 {
            q.frame(1.0 / 120.0);
        }
        assert!(q.level > 1);
        assert!(q.render_density().unwrap() >= 1.0);
    }

    #[test]
    fn phones_draw_fewer_pixels_before_dropping_a_level() {
        let mut q = GraphicsQuality::new(true, 5).phone();
        q.set(true, 5);
        q.hold(0.0);
        q.settle = 0.0;
        for _ in 0..(40 * 3) {
            q.frame(1.0 / 40.0);
        }
        assert_eq!(q.level, 5);
        assert!(q.render_density().unwrap() < 1.5);
        for _ in 0..(40 * 4) {
            q.frame(1.0 / 40.0);
        }
        assert!(q.level < 5);
        for _ in 0..(60 * 30) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.render_density(), Some(q.density_at(q.level)));
    }

    #[test]
    fn warm_phones_step_down() {
        let mut q = GraphicsQuality::new(true, 6).phone();
        q.set(true, 6);
        q.settle = 0.0;
        q.set_heat(1);
        assert!(q.frame(1.0 / 60.0));
        assert_eq!(q.level, 4);
        for _ in 0..(400 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, 4);
        assert_eq!(q.render_density(), Some(1.25 * 0.9));
        q.set_heat(0);
        for _ in 0..(400 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, GraphicsQuality::PHONE_TOP);
    }

    #[test]
    fn hotter_phones_step_down_further() {
        let mut q = GraphicsQuality::new(true, 6).phone();
        q.set(true, 6);
        q.settle = 0.0;
        q.set_heat(2);
        assert!(q.frame(1.0 / 60.0));
        assert_eq!(q.level, 3);
        for _ in 0..(60 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.render_density(), Some(1.25 * 0.8));
        q.set_heat(3);
        q.settle = 0.0;
        assert!(q.frame(1.0 / 60.0));
        assert_eq!(q.level, 2);
        q.set_heat(1);
        for _ in 0..(400 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, 4);
    }

    #[test]
    fn the_slowest_phones_pace_at_half_rate() {
        let mut q = GraphicsQuality::new(true, 1).phone();
        for _ in 0..(20 * 30) {
            if q.half_rate() {
                break;
            }
            q.frame(1.0 / 20.0);
        }
        assert!(q.half_rate());
        for _ in 0..(30 * 29) {
            q.frame(1.0 / 30.0);
        }
        assert!(q.half_rate());
        for _ in 0..(30 * 5) {
            q.frame(1.0 / 30.0);
        }
        assert!(!q.half_rate());
        for _ in 0..(20 * 10) {
            q.frame(1.0 / 20.0);
        }
        assert!(q.half_rate());
        assert_eq!(q.half_retry, GraphicsQuality::RETRY * 2.0);
        let mut fast = GraphicsQuality::new(true, 1).phone();
        for _ in 0..(60 * 60) {
            fast.frame(1.0 / 60.0);
        }
        assert!(!fast.half_rate());
    }

    #[test]
    fn low_end_phones_start_lowest_and_stay_low() {
        let mut q = GraphicsQuality::default().phone();
        q.low_end();
        assert_eq!(q.level, 1);
        for _ in 0..(400 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, GraphicsQuality::LOW_END_TOP);
        q.set(true, 6);
        assert_eq!(q.ceiling, 6);
        let mut fixed = GraphicsQuality::new(false, 8).phone();
        fixed.low_end();
        assert_eq!(fixed.level, 8);
        assert!(low_end_phone("Adreno (TM) 506", 0));
        assert!(low_end_phone("Adreno (TM) 610", 6_000_000_000));
        assert!(!low_end_phone("Adreno (TM) 740", 8_000_000_000));
        assert!(low_end_phone("Mali-G52 MC2", 4_000_000_000));
        assert!(!low_end_phone("Mali-G710 MC10", 8_000_000_000));
        assert!(low_end_phone("PowerVR Rogue GE8320", 0));
        assert!(low_end_phone("Mali-G78", 3_000_000_000));
    }

    #[test]
    fn browsers_never_draw_below_the_lowest_density() {
        assert_eq!(GraphicsQuality::default().lowest_density(), 0.0);
        assert_eq!(GraphicsQuality::default().browser().lowest_density(), 0.7);
        assert_eq!(GraphicsQuality::default().phone().browser().lowest_density(), 0.7);
        let mut software = GraphicsQuality::default().browser();
        software.software();
        assert_eq!(software.lowest_density(), 0.0);
        let mut q = GraphicsQuality::default().browser();
        q.start_at(2);
        assert_eq!(q.level, 2);
        q.start_at(5);
        assert_eq!(q.level, 2);
        assert!(!q.at_floor());
        q.start_at(1);
        assert!(q.at_floor());
    }

    #[test]
    fn auto_quality_holds_sixty() {
        let mut q = GraphicsQuality::new(true, 10);
        for _ in 0..1200 {
            q.frame(1.0 / 30.0);
        }
        assert!(q.level <= 3, "{}", q.level);
        let low = q.level;
        for _ in 0..600 {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, low);
        for _ in 0..(70 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert!(q.level > low);
        let mut fixed = GraphicsQuality::new(false, 1);
        for _ in 0..600 {
            fixed.frame(1.0 / 200.0);
        }
        assert_eq!(fixed.level, 1);
        assert!(!fixed.shadows() && fixed.smoothing() && fixed.lights() == 0);
    }

    #[test]
    fn lamps_follow_the_tree() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut lights = Vec::new();
        for class in
            [ClassKind::PointLight, ClassKind::SpotLight, ClassKind::PointLight, ClassKind::SurfaceLight]
        {
            let part = tree.create(ClassKind::Part, "Lamp").unwrap();
            tree.set_parent(part, Some(ws)).unwrap();
            let light = tree.create(class, "Light").unwrap();
            tree.set_parent(light, Some(part)).unwrap();
            lights.push((part, light));
        }
        let mut lamps = Lamps::default();
        let mut check = |tree: &InstanceTree, changes: bool| {
            assert_eq!(lamps.refresh(tree), changes);
            let mut fresh = Lamps::default();
            fresh.refresh(tree);
            assert_eq!(lamps.all, fresh.all);
            assert!(!lamps.refresh(tree));
        };
        check(&tree, true);
        let up = PropertyValue::Vec3(playlibre_instance::Vec3::new(0.0, 9.0, 0.0));
        tree.set(lights[1].0, Property::Position, up).unwrap();
        check(&tree, true);
        tree.set(lights[2].1, Property::Range, PropertyValue::Number(20.0)).unwrap();
        check(&tree, true);
        tree.set(lights[0].1, Property::Enabled, PropertyValue::Bool(false)).unwrap();
        check(&tree, true);
        tree.set(lights[0].1, Property::Name, PropertyValue::String("Off".into())).unwrap();
        check(&tree, false);
        tree.set_parent(lights[2].1, Some(lights[1].0)).unwrap();
        check(&tree, true);
        tree.destroy(lights[1].1).unwrap();
        check(&tree, true);
    }

    #[test]
    fn surface_lights_shine_from_their_face() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = tree.create(ClassKind::Part, "Panel").unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(4.0, 1.0, 4.0)))
            .unwrap();
        let light = tree.create(ClassKind::SurfaceLight, "Light").unwrap();
        tree.set_parent(light, Some(part)).unwrap();
        tree.set(light, Property::Face, PropertyValue::Enum(EnumValue::NormalId(NormalId::Top))).unwrap();
        tree.set_extra(light, "Shadows", Some(PropertyValue::Bool(true))).unwrap();
        let l = lamp(&tree, light, Some(part), ClassKind::SurfaceLight).unwrap();
        assert!(l.spot && l.shadows);
        assert!(l.transform.translation.abs_diff_eq(Vec3::new(0.0, 0.5, 0.0), 1e-4));
        assert!(l.transform.forward().abs_diff_eq(Vec3::Y, 1e-4));
    }

    #[test]
    fn auto_quality_drops_shadows() {
        let mut q = GraphicsQuality::new(true, 6);
        q.look = Some(6);
        for _ in 0..(40 * 30) {
            q.frame(1.0 / 30.0);
            if !q.shadows() {
                break;
            }
        }
        assert!(!q.shadows());
        assert_eq!(q.level, q.look());
    }

    #[test]
    fn auto_quality_soon_drops_the_costliest_effects() {
        // Automatic picked while the graphics were at the top.
        let mut q = GraphicsQuality::new(true, 10);
        q.look = Some(10);
        assert!(q.ambient_occlusion());
        let mut seconds = 0.0;
        while q.ambient_occlusion() && seconds < 60.0 {
            q.frame(0.3);
            seconds += 0.3;
        }
        assert!(seconds < 12.0, "{seconds}");
        assert!(!q.msaa() && q.shadows(), "nothing dearer takes its place");
        // Picked by hand, the top level keeps them however slow it runs.
        let mut q = GraphicsQuality::new(false, 10);
        for _ in 0..200 {
            q.frame(0.3);
        }
        assert!(q.ambient_occlusion());
    }

    /// Runs automatic for `seconds` on a made-up computer, two frames in
    /// flight: the processor takes `processor` seconds a frame, the graphics
    /// card `card` at the full look.
    fn run_on(q: &mut GraphicsQuality, seconds: f32, processor: f32, card: f32) {
        let mut at = 0.0;
        while at < seconds {
            let look = 0.3 + 0.07 * f32::from(q.look.unwrap_or(q.level));
            let dt = processor.max(card * look);
            q.frame(dt);
            at += dt;
        }
    }

    #[test]
    fn slow_computers_settle_on_the_plain_look() {
        for (processor, card) in [(0.372, 0.023), (0.004, 0.023)] {
            let mut q = GraphicsQuality::new(true, 6);
            q.set_target(COMPUTER_FPS);
            q.look = Some(6);
            run_on(&mut q, 60.0, processor, card);
            assert_eq!((q.level, q.look), (3, Some(3)));
        }
    }

    #[test]
    fn waiting_for_the_screen_automatic_climbs_only_with_room_to_spare() {
        // Ten minutes at 60 Hz on a slow card that takes `card` seconds for
        // the full look: the level it ends at and how often the look changed.
        let play = |card: f32| {
            let mut q = GraphicsQuality::default();
            q.set_target(60.0);
            q.look = Some(6);
            q.weak_card();
            let (mut changes, mut at) = (0, 0.0);
            while at < 600.0 {
                let busy = card * (0.3 + 0.07 * f32::from(q.look()));
                let dt = busy.max(1.0 / 60.0);
                q.set_busy(busy);
                let look = q.look();
                q.frame(dt);
                changes += u32::from(q.look() != look);
                at += dt;
            }
            (q.level, changes)
        };
        assert_eq!(play(0.026), (3, 0), "sixty frames a second, but only just");
        let (level, changes) = play(0.006);
        assert!(level >= 6 && changes == 1, "{level} {changes}");
    }

    /// What a frame takes on a slow card at 60 Hz with VSync: `card` seconds
    /// for every pixel and the full look.
    fn on_slow_card(q: &GraphicsQuality, card: f32) -> (f32, f32) {
        let share = q.render_share();
        let busy = card * (0.3 + 0.07 * f32::from(q.look())) * (0.3 + 0.7 * share * share);
        (busy, (busy * 60.0).ceil().max(1.0) / 60.0)
    }

    #[test]
    fn slow_cards_lower_the_look_to_reach_sixty() {
        let mut q = GraphicsQuality { look: Some(6), ..Default::default() };
        q.weak_card();
        q.set_target(60.0);
        let mut at = 0.0;
        let mut sixty_at = None;
        while at < 600.0 {
            let (busy, dt) = on_slow_card(&q, 0.035);
            q.set_busy(busy);
            q.frame(dt);
            at += dt;
            if dt < 0.02 {
                sixty_at.get_or_insert(at);
            } else if sixty_at.is_some() {
                panic!("back to {:.0} fps at {at:.0} s", 1.0 / dt);
            }
        }
        assert!(sixty_at.is_some_and(|t| t < 10.0), "{sixty_at:?}");
        assert!(q.smoothing() && !q.cannot_keep_up());
        assert_eq!(q.render_share(), 1.0);
    }

    #[test]
    fn slow_cards_say_when_even_the_lowest_level_is_too_slow() {
        let mut q = GraphicsQuality::default();
        q.weak_card();
        q.set_target(60.0);
        for _ in 0..600 {
            let (busy, dt) = on_slow_card(&q, 0.1);
            q.set_busy(busy);
            q.frame(dt);
        }
        assert_eq!(q.level, 1);
        assert!(q.cannot_keep_up());
        let mut fine = GraphicsQuality::default();
        fine.set_target(60.0);
        for _ in 0..600 {
            fine.frame(1.0 / 30.0);
        }
        assert!(!fine.cannot_keep_up());
    }

    #[test]
    fn phones_skip_costly_effects() {
        let phone = GraphicsQuality::new(false, 6).phone();
        assert!(!phone.screen_effects() && phone.small_colours());
        assert_eq!(phone.lights(), 8);
        assert!(GraphicsQuality::new(false, 8).phone().screen_effects());
        assert!(GraphicsQuality::new(false, 6).screen_effects());
        assert_eq!(GraphicsQuality::new(false, 6).lights(), 32);
        assert_eq!(phone.light_reach(), 160.0);
        assert_eq!(GraphicsQuality::new(false, 8).phone().light_reach(), 400.0);
    }

    #[test]
    fn slow_cards_draw_like_browsers_below_level_8() {
        let mut q = GraphicsQuality::new(false, 5);
        q.weak_card();
        assert!(q.lean());
        assert_eq!(q.light_reach(), 300.0);
        assert_eq!(q.lights(), 16);
        assert_eq!(q.shadow_detail(), (1, 1024));
        assert_eq!(q.shadow_distance(), 100.0);
        assert!(q.blob_shadows());
        let mut good = GraphicsQuality::new(false, 8);
        good.weak_card();
        assert_eq!(good.particles_each(), 400);
    }

    #[test]
    fn low_end_cards_start_with_smooth_edges_and_stay_low() {
        let mut q = GraphicsQuality::default();
        q.weak_card();
        q.low_end();
        assert_eq!(q.level, GraphicsQuality::WEAK_LOOK);
        assert!(q.smoothing());
        q.set(true, 6);
        for _ in 0..20_000 {
            q.frame(1.0 / 200.0);
        }
        assert!(q.level <= GraphicsQuality::LOW_END_TOP);
    }

    #[test]
    fn phones_leave_out_lamps_behind() {
        let ahead = Some(Vec3::NEG_Z);
        assert!(lamp_near(Vec3::new(0.0, 0.0, -50.0), 10.0, 160.0, ahead));
        assert!(lamp_near(Vec3::new(0.0, 0.0, 8.0), 10.0, 160.0, ahead));
        assert!(!lamp_near(Vec3::new(0.0, 0.0, 12.0), 10.0, 160.0, ahead));
        assert!(lamp_near(Vec3::new(0.0, 0.0, 12.0), 10.0, 160.0, None));
        assert!(!lamp_near(Vec3::new(0.0, 0.0, -200.0), 10.0, 160.0, ahead));
    }

    #[test]
    fn far_lamps_merge() {
        let mut tree = InstanceTree::new();
        let ids: Vec<InstanceId> = (0..4).map(|_| tree.create(ClassKind::PointLight, "L").unwrap()).collect();
        let at = |x: f32, z: f32, spot: bool| Lamp {
            spot,
            transform: Transform::from_xyz(x, 2.0, z),
            color: Color::WHITE,
            brightness: 1.0,
            range: 8.0,
            angle: 90.0,
            shadows: false,
            near: 0.5,
        };
        let mut wanted: HashMap<InstanceId, Lamp> = [
            (ids[0], at(2.0, 2.0, false)),
            (ids[1], at(4.0, 4.0, false)),
            (ids[2], at(100.0, 2.0, false)),
            (ids[3], at(102.0, 4.0, false)),
        ]
        .into();
        merge_lamps(&mut wanted, Vec3::new(100.0, 2.0, 0.0), 48.0);
        assert_eq!(wanted.len(), 3);
        let one = wanted[&ids[0]];
        assert!((one.transform.translation - Vec3::new(3.0, 2.0, 3.0)).length() < 1e-4);
        let power = one.brightness * one.range * one.range;
        assert!((power - 128.0).abs() < 1e-2);
        assert!(one.range >= 8.0 + 2.0_f32.sqrt());
        assert_eq!(wanted[&ids[2]], at(100.0, 2.0, false));
        wanted.insert(ids[1], at(4.0, 4.0, true));
        wanted.remove(&ids[0]);
        wanted.insert(ids[0], at(2.0, 2.0, false));
        merge_lamps(&mut wanted, Vec3::new(100.0, 2.0, 0.0), 48.0);
        assert_eq!(wanted.len(), 4);
    }

    #[test]
    fn lamps_out_of_view_are_left_out() {
        use bevy::camera::CameraProjection;
        let lens = PerspectiveProjection { fov: 1.2, aspect_ratio: 16.0 / 9.0, ..default() };
        let view = bevy::camera::primitives::Frustum(bevy::shape::ViewFrustum::from_clip_from_world(
            &lens.get_clip_from_view(),
        ));
        assert!(lamp_seen(&view, Vec3::new(0.0, 0.0, -50.0), 8.0, Vec3::ZERO));
        assert!(!lamp_seen(&view, Vec3::new(0.0, 0.0, 50.0), 8.0, Vec3::ZERO));
        assert!(!lamp_seen(&view, Vec3::new(100.0, 0.0, -10.0), 8.0, Vec3::ZERO));
        assert!(!lamp_seen(&view, Vec3::new(0.0, 100.0, -10.0), 8.0, Vec3::ZERO));
        assert!(lamp_seen(&view, Vec3::new(0.0, 6.0, 4.0), 8.0, Vec3::ZERO));
    }

    #[test]
    fn slow_cards_start_low() {
        assert!(slow_card("NVIDIA GeForce MX330", false));
        assert!(slow_card("NVIDIA GeForce GT 1030", false));
        assert!(slow_card("Intel(R) UHD Graphics (CML GT2)", true));
        assert!(!slow_card("NVIDIA GeForce RTX 3070 Ti", false));
        assert!(!slow_card("NVIDIA GeForce GTX 1650", false));
        assert!(!slow_card("Apple M2", true));
        assert!(!slow_card("ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)", true));
        assert!(slow_card("Mesa Intel(R) UHD Graphics 620 (KBL GT2)", false));
        assert!(slow_card("ANGLE (AMD, AMD Radeon(TM) Graphics Direct3D11 vs_5_0 ps_5_0)", false));
        assert!(!slow_card("Intel(R) Arc(TM) A770 Graphics", false));
        assert!(low_end_card("Intel(R) HD Graphics 520"));
        assert!(low_end_card("Intel(R) UHD Graphics 600"));
        assert!(!low_end_card("Intel(R) UHD Graphics 620"));
        assert!(!low_end_card("Intel(R) Iris(R) Xe Graphics"));
        assert!(slow_card("Mesa Intel(R) Graphics (ADL-N)", false));
        assert!(low_end_card("ANGLE (Intel, Mesa Intel(R) UHD Graphics 600 (GLK 2), OpenGL ES 3.2)"));
        assert!(low_end_card("ANGLE (Intel, Mesa Intel(R) UHD Graphics (JSL), OpenGL ES 3.2)"));
        assert!(low_end_card("ANGLE (Intel, Mesa Intel(R) Graphics (ADL-N), OpenGL ES 3.2)"));
        assert!(low_end_card("ANGLE (ARM, Mali-G72, OpenGL ES 3.2)"));
        assert!(low_end_card("ANGLE (Qualcomm, Adreno (TM) 618, OpenGL ES 3.2)"));
        assert!(!low_end_card("Qualcomm(R) Adreno(TM) X1-85 GPU"));
        assert!(!low_end_card("ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL ES 3.2)"));
        assert!(low_end_adapter("arm", "valhall", false));
        assert!(low_end_adapter("qualcomm", "adreno-6xx", true));
        assert!(!low_end_adapter("qualcomm", "adreno-7xx", false));
        assert!(low_end_adapter("intel", "gen-9", true));
        assert!(!low_end_adapter("intel", "gen-9", false));
        assert!(!low_end_adapter("intel", "xe-lpg", true));
        assert!(!low_end_adapter("nvidia", "", false));
        let mut q = GraphicsQuality::default();
        q.set_target(COMPUTER_FPS);
        q.look = Some(6);
        q.weak_card();
        assert_eq!((q.level, q.look), (3, Some(3)));
        assert!(q.small_colours() && !GraphicsQuality::new(false, 6).small_colours());
        // Easy games still get to the usual start.
        run_on(&mut q, 200.0, 0.0016, 0.0016);
        assert!(q.level >= 6 && q.shadows(), "{}", q.level);
        // A level picked by hand is kept.
        q.set(false, 10);
        assert_eq!(q.level, 10);
        q.set(true, 10);
        assert_eq!(q.level, 3);
    }

    #[test]
    fn auto_quality_backs_off_from_a_level_it_cannot_hold() {
        let mut q = GraphicsQuality::new(true, 4).phone();
        let mut changes = 0;
        for _ in 0..(600 * 60) {
            let dt = if q.level > 4 { 1.0 / 40.0 } else { 1.0 / 60.0 };
            if q.frame(dt) {
                changes += 1;
            }
        }
        assert!(changes <= 10, "{changes}");
        assert!(q.level <= 5);
    }

    #[test]
    fn phones_start_low_and_stay_in_the_middle() {
        let mut q = GraphicsQuality::default().phone();
        assert_eq!(q.level, 3);
        assert!(!q.shadows() && !q.smoothing() && !q.bloom());
        // However fast it runs, automatic stops at the middle.
        for _ in 0..(200 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, 6);
        assert!(!q.smoothing() && !q.bloom() && !q.neon_bloom(), "the costliest effects stay off");
        // Picking a level by hand still reaches the top.
        q.set(false, 10);
        assert!(q.smoothing() && q.bloom() && q.shadows());
        assert_eq!(q.shadow_detail(), (2, 2048));
        // And back on automatic, it still stops at the middle.
        q.set(true, 3);
        for _ in 0..(200 * 60) {
            q.frame(1.0 / 60.0);
        }
        assert_eq!(q.level, 6);
        assert_eq!(q.render_density(), Some(1.5));
        assert_eq!(GraphicsQuality::default().render_density(), None, "computers draw every pixel");
    }

    #[test]
    fn phones_spend_less_on_shadows_small_parts_and_far_models() {
        use bevy::light::ShadowFilteringMethod as Filter;
        let computer = GraphicsQuality::new(false, 5);
        let phone = GraphicsQuality::new(false, 5).phone();
        assert!(phone.is_phone() && !computer.is_phone());
        assert_eq!(
            (
                GraphicsQuality::new(false, 7).shadow_filter(),
                GraphicsQuality::new(false, 7).phone().shadow_filter()
            ),
            (Filter::Gaussian, Filter::Hardware2x2)
        );
        assert_eq!(
            (computer.shadow_filter(), phone.shadow_filter()),
            (Filter::Temporal, Filter::Hardware2x2)
        );
        assert!(phone.shadow_distance() < computer.shadow_distance());
        assert!(phone.smallest_caster() > 0.0 && computer.smallest_caster() == 0.0);
        let shadows = |l| GraphicsQuality::new(false, l).phone().shadow_distance();
        assert!(shadows(5) < shadows(7) && shadows(7) < shadows(9) && shadows(9) < shadows(10));
        assert!(phone.small_part_reach() < 1.0 && computer.small_part_reach() == 1.0);
        assert!(phone.detail_pixels() > computer.detail_pixels());
        assert!(phone.sky_reflections() && !GraphicsQuality::new(false, 4).phone().sky_reflections());
        assert!(GraphicsQuality::new(false, 1).sky_reflections());
        // A phone set to the top draws as a computer does.
        let top = GraphicsQuality::new(false, 10).phone();
        assert_eq!(top.shadow_filter(), Filter::Gaussian);
        assert_eq!(top.shadow_distance(), GraphicsQuality::new(false, 10).shadow_distance());
        assert_eq!(top.smallest_caster(), 0.0);
        assert_eq!((top.small_part_reach(), top.detail_pixels()), (1.0, 1.0));
    }

    #[test]
    fn edges_are_smoothed_after_drawing_below_level_8() {
        let mid = GraphicsQuality::new(false, 6);
        assert!(mid.smoothing() && !mid.msaa());
        let top = GraphicsQuality::new(false, 8);
        assert!(top.smoothing() && top.msaa());
        assert!(GraphicsQuality::new(false, 1).smoothing());
        assert!(GraphicsQuality::new(false, 2).smoothing() && !GraphicsQuality::new(false, 5).smaa());
        assert!(mid.smaa() && !top.smaa());
        assert!(!GraphicsQuality::new(false, 10).phone().smaa());
    }

    /// Automatic settles at level 3 on most computers, aiming as high as it
    /// does: edges stay smooth there.
    #[test]
    fn automatic_never_leaves_edges_jagged_on_a_computer() {
        for weak in [false, true] {
            let mut q = GraphicsQuality::default();
            if weak {
                q.weak_card();
            }
            q.set_target(COMPUTER_FPS);
            for _ in 0..20_000 {
                q.frame(if weak { 1.0 / 20.0 } else { 1.0 / 120.0 });
                assert!(q.smoothing(), "level {}", q.look());
            }
            assert_eq!(q.look(), if weak { 2 } else { 3 });
        }
    }

    #[test]
    fn upscaled_views_are_sharpened() {
        let mut phone = GraphicsQuality::new(false, 8).phone();
        assert!(!phone.sharpen() && phone.msaa());
        phone.set_upscaled(true);
        assert!(phone.sharpen() && phone.msaa());
        let mut low = GraphicsQuality::new(false, 2);
        low.set_upscaled(true);
        assert!(low.sharpen());
    }

    #[test]
    fn phones_build_the_view_up_over_frames() {
        let mut phone = GraphicsQuality::new(false, 5).phone();
        assert!(!phone.temporal());
        phone.set_upscaled(true);
        assert!(phone.temporal());
        phone.low_end();
        assert!(!phone.temporal());
        let mut computer = GraphicsQuality::new(false, 2);
        computer.set_upscaled(true);
        assert!(!computer.temporal());
    }

    #[test]
    fn the_short_way_back_from_a_depth_matches_the_whole_matrix() {
        use bevy::camera::CameraProjection;

        let mut lens =
            PerspectiveProjection { fov: 1.2, aspect_ratio: 16.0 / 9.0, ..default() }.get_clip_from_view();
        // Smoothing over time shifts the lens by part of a pixel.
        lens.z_axis.x += 0.0007;
        lens.z_axis.y -= 0.0004;
        let back = lens.inverse();
        for at in [Vec3::new(3.0, -2.0, -8.0), Vec3::new(-90.0, 40.0, -350.0), Vec3::new(0.0, 0.1, -0.5)] {
            let clip = lens * at.extend(1.0);
            let (xy, depth) = (Vec2::new(clip.x, clip.y) / clip.w, clip.z / clip.w);
            let whole = back * Vec4::new(xy.x, xy.y, depth, 1.0);
            let whole = whole.truncate() / whole.w;
            let across = xy * Vec2::new(back.x_axis.x, back.y_axis.y) + back.w_axis.truncate().truncate();
            let short = across.extend(back.w_axis.z) / (depth * back.z_axis.w);
            assert!(short.distance(whole) < 0.001 * at.length(), "{short} {whole}");
            assert!(short.distance(at) < 0.002 * at.length(), "{short} {at}");
        }
    }

    #[test]
    fn ambient_occlusion_is_for_computers_at_the_top_levels() {
        assert!(!GraphicsQuality::new(false, 8).ambient_occlusion());
        let top = GraphicsQuality::new(false, 9);
        assert!(top.ambient_occlusion() && top.smoothing() && !top.msaa() && top.smaa());
        assert!(!GraphicsQuality::new(false, 10).phone().ambient_occlusion());
    }

    /// Unchanged pictures aren't looked through, but one a script draws on
    /// again still reaches the screen.
    #[test]
    fn pictures_drawn_again_are_uploaded() {
        let rt =
            playlibre_script::ScriptRuntime::new_with_tree(playlibre_instance::InstanceTree::new()).unwrap();
        rt.run(
            "Draw",
            r#"
            local img = game:GetService("AssetService"):CreateEditableImage({ Size = Vector2.new(1, 1) })
            local label = Instance.new("ImageLabel")
            label.ImageContent = Content.fromObject(img)
            print(label.Image)
            local frame = 0
            game:GetService("RunService").Heartbeat:Connect(function()
                frame += 1
                local b = buffer.create(4)
                buffer.writeu32(b, 0, 0xff000000 + frame)
                img:WritePixelsBuffer(Vector2.zero, Vector2.new(1, 1), b)
            end)
            "#,
        )
        .unwrap();
        let name = rt.take_output().remove(0).text;
        assert!(rt.step(0.1).is_empty());
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<DrawnImages>()
            .add_systems(Update, refresh_drawn_images);
        let handle = app.world_mut().resource_scope(|world, mut drawn: Mut<DrawnImages>| {
            drawn.get(&name, &mut world.resource_mut::<Assets<Image>>()).unwrap()
        });
        let red = |app: &App| {
            app.world().resource::<Assets<Image>>().get(&handle).unwrap().data.as_ref().unwrap()[0]
        };
        app.update();
        app.update();
        assert_eq!(red(&app), 1);
        assert!(rt.step(0.1).is_empty());
        app.update();
        assert_eq!(red(&app), 2);
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn decals_cover_their_side_and_face_out() {
        let (pos, size) = (V::new(0.0, 5.0, 0.0), V::new(4.0, 2.0, 6.0));
        let (t, extent) = decal_transform(pos, size, V::ZERO, NormalId::Front);
        assert_eq!(extent, Vec2::new(4.0, 2.0));
        assert!(close(t.translation, Vec3::new(0.0, 5.0, -3.01)));
        // The square's +Z faces out of the front, and its top stays up.
        assert!(close(t.rotation * Vec3::Z, Vec3::NEG_Z));
        assert!(close(t.rotation * Vec3::Y, Vec3::Y));
        let (t, extent) = decal_transform(pos, size, V::ZERO, NormalId::Top);
        assert_eq!(extent, Vec2::new(4.0, 6.0));
        assert!(close(t.translation, Vec3::new(0.0, 6.01, 0.0)));
        assert!(close(t.rotation * Vec3::Z, Vec3::Y));
        // A part turned a quarter about Y takes its decal round with it.
        let (t, extent) = decal_transform(pos, size, V::new(0.0, 90.0, 0.0), NormalId::Right);
        assert_eq!(extent, Vec2::new(6.0, 2.0));
        assert!(close(t.rotation * Vec3::Z, Vec3::NEG_Z), "{:?}", t.rotation * Vec3::Z);
        assert!(close(t.translation, Vec3::new(0.0, 5.0, -2.01)));
    }
}
