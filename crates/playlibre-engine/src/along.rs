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
    streak: u8,
    /// The root hasn't moved since it was first looked at.
    new: bool,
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
        let gone = seen.0.distance(was.0);
        if gone < 1e-3 && seen.1.angle_between(was.1) < 1e-3 {
            return self.streak >= SURE;
        }
        self.new = false;
        let slack = gone * SLACK + 0.01;
        let straight = offset.distance(last) <= slack;
        let turning = (seen.1.inverse() * offset).distance(was.1.inverse() * last) <= slack;
        let ahead = |turn: Quat, offset: Vec3| turn.inverse() * offset.normalize_or_zero();
        let aimed = aims && ahead(at.1, offset).distance(ahead(turned, last)) * offset.length() <= slack;
        if straight != turning {
            self.turns = turning;
        }
        self.streak =
            if straight || turning || aimed { (self.streak + 1).min(LONG) } else { self.streak / 2 };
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
    let Along { parts: items, leads } = &mut *along;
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
    let root = Root {
        seen: pose(scripted.root),
        now: pose(now),
        blend,
    };
    motion.root = Some(root);

    let (epoch, touched) = tree.touched_since(scripted.from);
    let count = scripted.to.saturating_sub(scripted.from);
    if epoch == scripted.epoch && count <= touched.len() {
        let (by_scripts, after) = touched.split_at(count);
        if !by_scripts.is_empty() && by_scripts.len() + items.len() <= MOST {
            later.clear();
            later.extend(after);
            for id in by_scripts {
                let Some(&entity) = entities.0.get(id) else { continue };
                let Ok(t) = parts.get(entity) else { continue };
                if t.translation.distance_squared(root.seen.0) > REACH * REACH
                    || items.contains_key(&entity)
                    || later.contains(id)
                    || tree.is_descendant_of(*id, character.model).unwrap_or(false)
                {
                    continue;
                }
                items.insert(entity, Item::new(*id, None, (t.translation, t.rotation)));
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
        turns.is_some() || item.lead.is_none() && (item.keeps.streak > 0 || item.keeps.new)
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

    const SHAKE: &str = r#"
        local cam, on = workspace.CurrentCamera, false
        game:GetService("RunService"):BindToRenderStep("Shake", 300, function()
            on = not on
            cam.CFrame *= CFrame.new(0, 0, if on then 0.02 else 0.04)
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
        for (script, slack) in [(LOOK, 0.01), (SHAKE, 0.05)] {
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
}
