//! Draws what scripts put by our own character as far on as the character is.

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use playlibre_instance::InstanceId;

use crate::between::{Motion, Rider};
use crate::physics::{Blend, orientation_quat};
use crate::view::{EngineState, PartEntities, to_bevy};

/// Moves in a row that a part has to go along with the character.
const SURE: u8 = 3;
const LONG: u8 = 12;
/// How much of the character's move it may differ by.
const SLACK: f32 = 0.25;
const MOST: usize = 4000;
/// How far from the root a part is looked at, in studs.
const REACH: f32 = 64.0;
/// Frames before a part that went its own way is looked at again.
const AGAIN: u32 = 90;

/// The own character's root in the frame being drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Root {
    /// As scripts saw it.
    pub seen: (Vec3, Quat),
    /// Where it is.
    pub now: (Vec3, Quat),
    /// How it's drawn, when it's between two ticks.
    pub blend: Option<(Blend, f32)>,
}

impl Root {
    fn put(&self, (at, turn): (Vec3, Quat), turns: bool) -> (Vec3, Quat) {
        let by = if turns { self.now.1 * self.seen.1.inverse() } else { Quat::IDENTITY };
        (self.now.0 + by * (at - self.seen.0), by * turn)
    }
}

/// How something has kept its place by the root.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Keeps {
    last: Option<((Vec3, Quat), (Vec3, Quat))>,
    turns: bool,
    /// How far it went from the root last time, and the last time it kept by it.
    drift: [Option<Vec3>; 2],
    /// How far the root went, and it from the root, when last looked at
    /// for its pace.
    pace: Option<(Vec3, Vec3)>,
    /// It drifted the same while the root changed pace.
    drifts: bool,
    streak: u8,
    /// The root hasn't moved since it was first looked at.
    new: bool,
    /// Moves of the root it was looked at for.
    looks: u8,
}

impl Keeps {
    /// Looks at where it is now. `aims`: keeping the root in the same place
    /// before it counts too.
    pub fn look(&mut self, seen: (Vec3, Quat), at: (Vec3, Quat), aims: bool) -> bool {
        let offset = at.0 - seen.0;
        let Some((was, (last, turned))) = self.last.replace((seen, (offset, at.1))) else {
            self.new = true;
            return false;
        };
        let change = offset - last;
        let drift = self.drift[0].replace(change);
        let went = seen.0 - was.0;
        let gone = went.length();
        if gone < 1e-3 && seen.1.angle_between(was.1) < 1e-3 {
            self.pace = Some((went, change));
            return self.streak >= SURE;
        }
        self.new = false;
        self.looks = self.looks.saturating_add(1);
        let slack = gone * SLACK + 0.01;
        let even = |d: Option<Vec3>| d.is_some_and(|d| change.distance(d) <= slack);
        match self.pace {
            Some((before, then)) if before.distance(went) > slack * 2.0 => {
                self.drifts = change.distance(then) <= slack;
                self.pace = Some((went, change));
            }
            None => self.pace = Some((went, change)),
            _ => {}
        }
        let drifts = !aims && self.drifts && (even(drift) || even(self.drift[1]));
        if drifts {
            self.drift[1] = Some(change);
        }
        let straight = change.length() <= slack || drifts;
        let turning = (seen.1.inverse() * offset).distance(was.1.inverse() * last) <= slack;
        let ahead = |turn: Quat, offset: Vec3| turn.inverse() * offset.normalize_or_zero();
        let aimed = aims && ahead(at.1, offset).distance(ahead(turned, last)) * offset.length() <= slack;
        let mut moved = at.0.distance(was.0 + last);
        if aims {
            moved += at.1.angle_between(turned) * offset.length();
        }
        self.streak = match straight || turning || aimed {
            true if moved <= slack => self.streak,
            true => (self.streak + 1).min(LONG),
            false => self.streak / 2,
        };
        if straight != turning && moved > slack {
            self.turns = turning;
        }
        self.streak >= SURE
    }
}

struct Item {
    id: InstanceId,
    /// The part it is welded to, when that is what scripts move.
    lead: Option<InstanceId>,
    keeps: Keeps,
    real: (Vec3, Quat),
    drawn: Option<(Vec3, Quat)>,
}

#[derive(Resource, Default)]
pub(crate) struct Along {
    parts: HashMap<Entity, Item>,
    leads: HashMap<InstanceId, bool>,
    loose: HashMap<Entity, u32>,
    fresh: Vec<(f32, Entity, InstanceId, (Vec3, Quat))>,
    frame: u32,
}

type Parts<'w, 's> = Query<'w, 's, &'static mut Transform, crate::clusters::Parts>;

/// Puts them where they are, for the tree to be copied over.
pub(crate) fn put_back(mut along: ResMut<Along>, mut motion: ResMut<Motion>, mut parts: Parts) {
    motion.riders.clear();
    along.parts.retain(|entity, item| {
        let Ok(mut t) = parts.get_mut(*entity) else { return false };
        item.drawn = Some((t.translation, t.rotation));
        if item.drawn != Some(item.real) {
            (t.translation, t.rotation) = item.real;
        }
        true
    });
}

pub(crate) fn go_along(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut along: ResMut<Along>,
    mut parts: Parts,
    mut motion: ResMut<Motion>,
    mut later: Local<HashSet<InstanceId>>,
    mut froms: Local<HashMap<Entity, (Vec3, Quat)>>,
) {
    motion.root = None;
    let Along { parts: items, leads, loose, fresh, frame } = &mut *along;
    *frame = frame.wrapping_add(1);
    let frame = *frame;
    if frame.is_multiple_of(AGAIN) {
        loose.retain(|_, until| *until > frame);
    }
    let tree = engine.tree.borrow();
    let session = engine.session.as_ref().map(|s| s.shown());
    let found = session.and_then(|s| {
        let c = s.character()?;
        Some((s, c, s.scripted?, tree.pose(c.root)?))
    });
    let Some((session, character, scripted, now)) = found else {
        items.clear();
        return;
    };
    let pose = |(at, turn)| (to_bevy(at), orientation_quat(turn));
    let physics = session.physics();
    let blend = physics
        .drawn_between()
        .find(|(id, at, _)| *id == character.root && !motion.aside && *at == now.0)
        .map(|(.., blend)| (blend, physics.blend_amount()));
    let root = Root { seen: pose(scripted.root), now: pose(now), blend };
    motion.root = Some(root);

    let (epoch, touched) = tree.touched_since(scripted.from);
    let count = scripted.to.saturating_sub(scripted.from);
    if epoch == scripted.epoch && count <= touched.len() {
        let (by_scripts, after) = touched.split_at(count);
        if !by_scripts.is_empty() {
            later.clear();
            later.extend(after);
            fresh.clear();
            for id in by_scripts {
                let Some(&entity) = entities.0.get(id) else { continue };
                let Ok(t) = parts.get(entity) else { continue };
                let far = t.translation.distance_squared(root.seen.0);
                if far > REACH * REACH
                    || items.contains_key(&entity)
                    || loose.get(&entity).is_some_and(|until| *until > frame)
                    || later.contains(id)
                    || tree.is_descendant_of(*id, character.model).unwrap_or(false)
                {
                    continue;
                }
                fresh.push((far, entity, *id, (t.translation, t.rotation)));
            }
            let room = MOST.saturating_sub(items.len());
            if fresh.len() > room {
                fresh.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut farthest: Vec<_> = items
                    .iter()
                    .filter(|(_, i)| i.lead.is_none() && i.keeps.streak < SURE)
                    .map(|(e, i)| (i.real.0.distance_squared(root.seen.0), *e))
                    .collect();
                farthest.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
                let mut farthest = farthest.into_iter();
                let mut taken = room;
                for (far, ..) in &fresh[room..] {
                    let Some((_, out)) = farthest.next().filter(|(f, _)| f > far) else { break };
                    items.remove(&out);
                    taken += 1;
                }
                fresh.truncate(taken);
            }
            for (_, entity, id, real) in fresh.drain(..) {
                items.insert(entity, Item::new(id, None, real));
            }
        }
    }
    if items.is_empty() {
        return;
    }
    let ridden: HashSet<Entity> = motion.riders.iter().map(|r| r.entity).collect();
    items.retain(|entity, _| !ridden.contains(entity));
    leads.clear();
    for (entity, item) in items.iter_mut().filter(|(_, i)| i.lead.is_none()) {
        let Ok(t) = parts.get(*entity) else { continue };
        item.real = (t.translation, t.rotation);
        if item.keeps.look(root.seen, item.real, false) {
            leads.insert(item.id, item.keeps.turns);
        }
    }
    if !leads.is_empty() {
        for (id, lead) in physics.welded_to().filter(|(_, lead)| leads.contains_key(lead)) {
            let Some(&entity) = entities.0.get(&id).filter(|e| !ridden.contains(*e)) else { continue };
            let Ok(t) = parts.get(entity) else { continue };
            let real = (t.translation, t.rotation);
            let item = items.entry(entity).or_insert_with(|| Item::new(id, Some(lead), real));
            (item.lead, item.real) = (Some(lead), real);
        }
    }
    items.retain(|entity, item| {
        let turns = leads.get(&item.lead.unwrap_or(item.id)).copied();
        let mut to = item.real;
        if let Some(turns) = turns {
            to = root.put(item.real, turns);
            if let Some((blend, a)) = root.blend {
                let rider = Rider {
                    id: item.id,
                    entity: *entity,
                    blend,
                    offset: to.0 - root.now.0,
                    rotation: to.1,
                    placed: item.real.0,
                    turns,
                };
                to = rider.at(a);
                motion.riders.push(rider);
            }
        }
        if let Some(from) = item.drawn {
            froms.insert(*entity, from);
        }
        if let Ok(mut t) = parts.get_mut(*entity)
            && (t.translation, t.rotation) != to
        {
            (t.translation, t.rotation) = to;
        }
        let keep = turns.is_some()
            || item.lead.is_none()
                && (item.keeps.streak > 0 || item.keeps.new || item.keeps.drifts || item.keeps.looks < LONG);
        if !keep && item.lead.is_none() {
            loose.insert(*entity, frame + AGAIN);
        }
        keep
    });
    motion.start_from(&mut froms);
}

impl Item {
    fn new(id: InstanceId, lead: Option<InstanceId>, real: (Vec3, Quat)) -> Self {
        Item { id, lead, keeps: Keeps::default(), real, drawn: None }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::time::TimeUpdateStrategy;
    use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3 as V};

    use super::*;
    use crate::CharacterInput;
    use crate::view::{CameraRig, EnginePlugin, PlayInput};

    const FOLLOW: &str = r#"
        local run = game:GetService("RunService")
        local me = game.Players.LocalPlayer
        local char = me.Character or me.CharacterAdded:Wait()
        local root = char:WaitForChild("HumanoidRootPart")
        local function made(name)
            local p = Instance.new("Part")
            p.Name = name
            p.Anchored, p.CanCollide = true, false
            p.Parent = workspace
            return p
        end
        local early, late, still = made("Early"), made("Late"), made("Still")
        still.Position = Vector3.new(30, 5, 0)
        run.Heartbeat:Connect(function() early.CFrame = root.CFrame * CFrame.new(0, 3, 0) end)
        run.RenderStepped:Connect(function() late.Position = root.Position + Vector3.new(0, 5, 0) end)
    "#;

    const LOOK: &str = r#"
        local root = game.Players.LocalPlayer.Character.HumanoidRootPart
        local cam, at = workspace.CurrentCamera, 0
        cam.CameraType = Enum.CameraType.Scriptable
        game:GetService("RunService").RenderStepped:Connect(function(dt)
            at += dt
            cam.CFrame = CFrame.new(root.Position) * CFrame.Angles(0, at, 0) * CFrame.new(0, 0, 12)
        end)
    "#;

    const TURN: &str = r#"
        local at = 0
        game:GetService("RunService").RenderStepped:Connect(function(dt)
            at += dt
            workspace.Still.CFrame = CFrame.new(30, 5, 0) * CFrame.Angles(at, 0, 0)
        end)
    "#;

    const SHAKE: &str = r#"
        local cam, on = workspace.CurrentCamera, false
        game:GetService("RunService"):BindToRenderStep("Shake", 300, function()
            on = not on
            cam.CFrame *= CFrame.new(0, 0, if on then 0.02 else 0.04)
        end)
    "#;

    const GUIDE: &str = r#"
        local run = game:GetService("RunService")
        local me = game.Players.LocalPlayer
        local char = me.Character or me.CharacterAdded:Wait()
        local root = char:WaitForChild("HumanoidRootPart")
        char:WaitForChild("Humanoid").WalkSpeed = SPEED
        local goal = Vector3.new(300, 0, 0)
        local dashes = {}
        for i = 1, 40 do
            local d = Instance.new("Part")
            d.Name = "Dash" .. i
            d.Anchored, d.CanCollide = true, false
            d.Size = Vector3.new(0.6, 0.2, 1.6)
            d.Parent = workspace
            dashes[i] = d
        end
        local moved = {}
        for i = 1, 5000 do
            local p = Instance.new("Part")
            p.Anchored, p.CanCollide = true, false
            p.Name = "Belt"
            p.Size = Vector3.new(0.5, 0.5, 0.5)
            p.Parent = workspace
            moved[i] = p
        end
        local flow, belt = 0, 0
        run.Heartbeat:Connect(function(dt)
            belt += dt * 4
            for i, p in moved do
                p.Position = Vector3.new(i % 50 - 25, 1, (i // 50 + belt) % 100 - 50)
            end
        end)
        local cam = workspace.CurrentCamera
        cam.CameraType = Enum.CameraType.Scriptable
        run:BindToRenderStep("TopDown", Enum.RenderPriority.Camera.Value, function()
            local at = root.Position
            cam.CFrame = CFrame.lookAt(at + Vector3.new(0, 40, 0), at + Vector3.new(0.08, 0, 0))
        end)
        run.RenderStepped:Connect(function(dt)
            flow += dt * 6
            local from = root.Position
            local dir = Vector3.new(goal.X - from.X, 0, goal.Z - from.Z).Unit
            for i, d in dashes do
                local t = (i - 1) * 3 + flow % 3
                local p = Vector3.new(from.X + dir.X * t, from.Y - 2.5, from.Z + dir.Z * t)
                d.CFrame = CFrame.lookAt(p, p + dir)
            end
        end)
    "#;

    const TOP_DOWN: &str = r#"
        local root = game.Players.LocalPlayer.Character.HumanoidRootPart
        local cam, base = workspace.CurrentCamera, root.Position.Y
        cam.CameraType = Enum.CameraType.Scriptable
        game:GetService("RunService"):BindToRenderStep("Top", 200, function(dt)
            base += (root.Position.Y - base) * (1 - math.exp(-8 * dt))
            local at = Vector3.new(root.Position.X, base, root.Position.Z)
            cam.CFrame = CFrame.lookAt(at + Vector3.yAxis * 20, at + Vector3.xAxis * 0.04, Vector3.xAxis)
        end)
    "#;

    fn run(app: &mut App, source: &str) {
        let mut engine = app.world_mut().non_send_mut::<EngineState>();
        let session = engine.session.as_mut().unwrap();
        session.runtime().run("Test", source).unwrap();
    }

    fn walking(every: f32) -> App {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set(floor, Property::Size, PropertyValue::Vec3(V::new(400.0, 1.0, 400.0))).unwrap();
        tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(floor, Some(ws)).unwrap();
        let script = tree.create(ClassKind::LocalScript, "Follow").unwrap();
        tree.set(script, Property::Source, PropertyValue::String(FOLLOW.into())).unwrap();
        let place = tree.service(ClassKind::StarterPlayer).unwrap();
        let place = tree.find_first_child_of_class(place, ClassKind::StarterPlayerScripts).unwrap().unwrap();
        tree.set_parent(script, Some(place)).unwrap();
        let mut engine = EngineState::new(tree);
        engine.session = Some(crate::PlaySession::start(engine.tree.clone(), true).unwrap());
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(EnginePlugin);
        app.add_systems(Update, crate::view::follow_camera.after(crate::view::EngineSet::Sync));
        app.world_mut().spawn((
            CameraRig::default(),
            Transform::default(),
            Projection::default(),
            Camera::default(),
        ));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(every)));
        app.insert_non_send(engine);
        (0..(1.0 / every) as usize).for_each(|_| app.update());
        let move_dir = V::new(0.0, 0.0, 1.0);
        app.insert_resource(PlayInput(CharacterInput { move_dir, ..Default::default() }));
        app
    }

    /// Where `Early`, `Late` and `Still` are drawn from the root, and the root.
    fn drawn(app: &mut App) -> [Vec3; 4] {
        let ids = {
            let engine = app.world().non_send::<EngineState>();
            let tree = engine.tree.borrow();
            let named = |n| tree.find_first_child(tree.workspace(), n).unwrap().unwrap();
            let root = engine.session.as_ref().unwrap().character().unwrap().root;
            [named("Early"), named("Late"), named("Still"), root]
        };
        let entities = app.world().resource::<PartEntities>();
        let [a, b, c, root] =
            ids.map(|id| app.world().get::<Transform>(entities.0[&id]).unwrap().translation);
        [a - root, b - root, c, root]
    }

    #[test]
    fn what_scripts_put_by_the_character_is_drawn_with_it() {
        for every in [1.0 / 30.0, 1.0 / 60.0, 1.0 / 144.0, 1.0 / 400.0] {
            let mut app = walking(every);
            (0..(0.3 / every) as usize).for_each(|_| app.update());
            let start = drawn(&mut app)[3];
            for _ in 0..(0.5 / every) as usize {
                app.update();
                let [early, late, still, _] = drawn(&mut app);
                assert!(early.distance(Vec3::Y * 3.0) < 0.01, "{every} {early}");
                assert!(late.distance(Vec3::Y * 5.0) < 0.01, "{every} {late}");
                assert_eq!(still, Vec3::new(30.0, 5.0, 0.0));
            }
            assert!(drawn(&mut app)[3].distance(start) > 5.0);
            app.insert_resource(PlayInput::default());
            (0..(0.5 / every) as usize).for_each(|_| app.update());
            let [early, late, ..] = drawn(&mut app);
            assert!(early.distance(Vec3::Y * 3.0) < 1e-3 && late.distance(Vec3::Y * 5.0) < 1e-3);
        }
    }

    #[test]
    fn what_scripts_keep_in_place_stays_as_the_character_starts_and_turns() {
        for every in [1.0 / 60.0, 1.0 / 144.0, 1.0 / 400.0] {
            let mut app = walking(every);
            run(&mut app, TURN);
            for i in 0..12 {
                let (x, z) =
                    [(1.0, 0.0), (0.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, 0.0), (0.0, -1.0)][i % 6];
                let move_dir = V::new(x, 0.0, z);
                app.insert_resource(PlayInput(CharacterInput { move_dir, ..Default::default() }));
                for _ in 0..(0.2 / every) as usize {
                    app.update();
                    let at = drawn(&mut app)[2];
                    assert!(at.distance(Vec3::new(30.0, 5.0, 0.0)) < 1e-4, "{every} {i} {at}");
                }
            }
        }
    }

    #[test]
    fn heavy_games_draw_it_with_the_character_too() {
        for gone in [0.3, 0.8, 1.0] {
            let every = 1.0 / 30.0;
            let mut app = walking(every);
            app.add_systems(PreUpdate, move |mut motion: ResMut<Motion>| {
                motion.pretend(every, gone);
            });
            (0..15).for_each(|_| app.update());
            for _ in 0..30 {
                app.update();
                let [early, late, ..] = drawn(&mut app);
                assert!(early.distance(Vec3::Y * 3.0) < 0.02, "{gone} {early}");
                assert!(late.distance(Vec3::Y * 5.0) < 0.02, "{gone} {late}");
            }
        }
    }

    #[test]
    fn a_camera_scripts_move_goes_with_the_character() {
        for (script, slack) in [(LOOK, 0.01), (SHAKE, 0.05), (TOP_DOWN, 0.01)] {
            for every in [1.0 / 60.0, 1.0 / 144.0, 1.0 / 400.0] {
                let mut app = walking(every);
                run(&mut app, script);
                (0..(0.5 / every) as usize).for_each(|_| app.update());
                let mut far = Vec::new();
                for _ in 0..(0.5 / every) as usize {
                    app.update();
                    let root = drawn(&mut app)[3];
                    let world = app.world_mut();
                    let at = *world.query_filtered::<&Transform, With<CameraRig>>().single(world).unwrap();
                    far.push(at.rotation.inverse() * (root - at.translation));
                }
                for pair in far.windows(2) {
                    assert!(pair[0].distance(pair[1]) < slack, "{every} {far:?}");
                }
            }
        }
    }

    #[test]
    fn a_guide_line_and_a_camera_above_go_with_the_character() {
        let mut worst = Vec::new();
        let rates = [1.0 / 30.0, 1.0 / 60.0, 1.0 / 144.0, 1.0 / 240.0].map(|e| (e, None));
        for speed in [16, 60] {
            for (every, gone) in rates.into_iter().chain([(1.0 / 30.0, Some(0.3)), (1.0 / 30.0, Some(1.0))]) {
                let mut app = walking(every);
                if let Some(gone) = gone {
                    app.add_systems(PreUpdate, move |mut motion: ResMut<Motion>| {
                        motion.pretend(every, gone);
                    });
                }
                app.insert_resource(PlayInput::default());
                run(&mut app, &GUIDE.replace("SPEED", &speed.to_string()));
                (0..(0.2 / every) as usize).for_each(|_| app.update());
                let input = CharacterInput { move_dir: V::new(0.0, 0.0, 1.0), ..Default::default() };
                app.insert_resource(PlayInput(input));
                (0..(0.5 / every) as usize).for_each(|_| app.update());
                let (ids, belt) = {
                    let engine = app.world().non_send::<EngineState>();
                    let tree = engine.tree.borrow();
                    let ws = tree.workspace();
                    let named = |n: &str| tree.find_first_child(ws, n).unwrap().unwrap();
                    ((1..=6).map(|i| named(&format!("Dash{i}"))).collect::<Vec<_>>(), named("Belt"))
                };
                let (mut off, mut far) = (0.0f32, Vec::new());
                for _ in 0..(0.5 / every) as usize {
                    app.update();
                    let root = drawn(&mut app)[3];
                    let entities = app.world().resource::<PartEntities>();
                    let across = (Vec3::new(300.0, 0.0, 0.0) - root).with_y(0.0).normalize().cross(Vec3::Y);
                    for id in &ids {
                        let p = app.world().get::<Transform>(entities.0[id]).unwrap().translation;
                        off = off.max((p - root).with_y(0.0).dot(across).abs());
                    }
                    let real = {
                        let engine = app.world().non_send::<EngineState>();
                        to_bevy(engine.tree.borrow().get_vec3(belt, Property::Position).unwrap())
                    };
                    let shown = app.world().get::<Transform>(entities.0[&belt]).unwrap().translation;
                    assert!(shown.distance(real) < 1e-3, "{speed} {every} {gone:?}: belt {shown} {real}");
                    let world = app.world_mut();
                    let at = *world.query_filtered::<&Transform, With<CameraRig>>().single(world).unwrap();
                    far.push((at.translation - root).with_y(0.0));
                }
                let sway = far.windows(2).map(|p| p[0].distance(p[1])).fold(0.0, f32::max);
                println!("{speed} speed, {every:.4} {gone:?}: line off by {off:.3}, camera sways {sway:.3}");
                let step = speed as f32 * every;
                if off > step * 0.07 || sway > step * 0.02 + 0.005 {
                    worst
                        .push(format!("{speed} speed, {every:.4} {gone:?}: line {off:.3}, camera {sway:.3}"));
                }
            }
        }
        assert!(worst.is_empty(), "{worst:#?}");
    }

    const AIM: &str = r#"
        local cam = workspace.CurrentCamera
        local gun = Instance.new("Part")
        gun.Name = "Gun"
        gun.Anchored, gun.CanCollide = true, false
        gun.Parent = workspace
        game:GetService("RunService"):BindToRenderStep("Gun", Enum.RenderPriority.Camera.Value + 1, function()
            gun.CFrame = cam.CFrame * CFrame.new(1, -1, -3)
        end)
    "#;

    #[test]
    fn what_scripts_put_by_the_camera_turns_with_it() {
        for every in [1.0 / 15.0, 1.0 / 30.0, 1.0 / 60.0, 1.0 / 144.0] {
            let mut app = walking(every);
            app.insert_resource(PlayInput::default());
            let mut host = {
                let mut engine = app.world_mut().non_send_mut::<EngineState>();
                let world = engine.tree.borrow().clone();
                engine.session.take().unwrap().stop();
                let world = std::rc::Rc::new(std::cell::RefCell::new(world));
                let host = crate::PlaySession::host(world, 0, None, true).unwrap();
                let at = format!("127.0.0.1:{}", host.host_address().unwrap().port());
                let empty = std::rc::Rc::new(std::cell::RefCell::new(InstanceTree::new()));
                let guest = crate::PlaySession::join(empty, &at, "Bea").unwrap();
                engine.tree = guest.runtime().tree().clone();
                engine.session = Some(guest);
                host
            };
            app.add_systems(
                PreUpdate,
                move |mut rigs: Query<&mut CameraRig>, mut engine: NonSendMut<EngineState>| {
                    for mut rig in &mut rigs {
                        rig.yaw += 4.0 * every;
                        engine.show_rig(*rig, false);
                    }
                },
            );
            let began = web_time::Instant::now();
            let mut steps = 0;
            while steps < 60 {
                host.step(every, CharacterInput::default());
                app.update();
                std::thread::sleep(Duration::from_millis(1));
                let engine = app.world().non_send::<EngineState>();
                steps += usize::from(engine.session.as_ref().unwrap().character().is_some());
                assert!(began.elapsed() < Duration::from_secs(20), "never joined");
            }
            run(&mut app, AIM);
            let move_dir = V::new(0.0, 0.0, 1.0);
            app.insert_resource(PlayInput(CharacterInput { move_dir, ..Default::default() }));
            (0..5).for_each(|_| app.update());
            for _ in 0..(0.5 / every) as usize {
                app.update();
                let gun = {
                    let engine = app.world().non_send::<EngineState>();
                    let tree = engine.tree.borrow();
                    tree.find_first_child(tree.workspace(), "Gun").unwrap().unwrap()
                };
                let entity = app.world().resource::<PartEntities>().0[&gun];
                let gun = app.world().get::<Transform>(entity).unwrap().translation;
                let world = app.world_mut();
                let eye = *world.query_filtered::<&Transform, With<CameraRig>>().single(world).unwrap();
                let gun = eye.rotation.inverse() * (gun - eye.translation);
                assert!(gun.distance(Vec3::new(1.0, -1.0, -3.0)) < 0.01, "{every} {gun}");
            }
        }
    }

    #[test]
    fn a_camera_keeps_the_root_in_place_and_a_still_one_stays() {
        let mut keeps = Keeps::default();
        let root = |i: i32| (Vec3::X * i as f32 * 0.3, Quat::IDENTITY);
        let round = |i: i32| {
            let turn = Quat::from_rotation_y(i as f32 * 0.2);
            (root(i).0 + turn * Vec3::Z * 12.0, turn)
        };
        assert!((0..6).map(|i| keeps.look(root(i), round(i), true)).last().unwrap());
        let mut keeps = Keeps::default();
        let still = (Vec3::new(0.0, 5.0, 20.0), Quat::IDENTITY);
        assert!(!(0..20).any(|i| keeps.look(root(i), still, true)));
    }

    #[test]
    fn what_stands_still_stays_while_the_character_turns_or_creeps() {
        for aims in [false, true] {
            let mut keeps = Keeps::default();
            let still = (Vec3::new(4.0, 2.0, 0.0), Quat::IDENTITY);
            let turned = |i: i32| (Vec3::ZERO, Quat::from_rotation_y(i as f32 * 0.1));
            let creeping = |i: i32| (Vec3::X * i as f32 * 0.005, Quat::IDENTITY);
            assert!(!(0..20).any(|i| keeps.look(turned(i), still, aims)));
            assert!(!(0..20).any(|i| keeps.look(creeping(i), still, aims)));
        }
        let mut keeps = Keeps::default();
        let turned = |i: i32| (Vec3::ZERO, Quat::from_rotation_y(i as f32 * 0.1));
        let held = |i: i32| (turned(i).1 * Vec3::Z * 3.0, turned(i).1);
        assert!((0..6).map(|i| keeps.look(turned(i), held(i), false)).last().unwrap());
    }
}
