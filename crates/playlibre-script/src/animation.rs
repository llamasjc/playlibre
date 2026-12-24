//! Animations for scripts: `Animator:LoadAnimation(animation)` (and the
//! older `Humanoid:LoadAnimation`) gives an animation track to `Play`,
//! `Stop` and `AdjustSpeed`. The engine asks [`pose_for`] how each
//! character's limbs should be turned.
//!
//! A track plays a built-in clip (`playlibre://wave`), a keyframe sequence
//! a script registered (or the engine supplied for an asset id), one read
//! from the game's animation files (see `crate::anim_files`), or, for an
//! asset playlibre can't fetch, the built-in clip that the character's
//! animate script means by the animation's name (its wave, jump, climb and
//! so on), else nothing for a second. A track whose file is still on its
//! way from the Hub plays that stand-in until the file arrives.

use std::rc::Rc;

use mlua::{Lua, MetaMethod, MultiValue, UserData, UserDataFields, UserDataMethods, Value};
use playlibre_instance::animation::{Clip, Pose, clip};
use playlibre_instance::{ClassKind, InstanceId, Property, PropertyValue};

use crate::bindings::{Signal, SignalKind, as_instance, fire, host, push_instance, require_class};
use crate::keyframes::{CORE, Layer, Layers, Motion, blend, clip_moves, enum_number, from_sequence, id_key};
use crate::names::animation as names;

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// One loaded animation on one humanoid.
struct Track {
    id: u64,
    humanoid: InstanceId,
    animation: InstanceId,
    clip: Rc<Motion>,
    looped: bool,
    /// Its `AnimationPriority` number: higher ones play over lower ones.
    priority: u32,
    /// How far in it was when its keyframes and markers were last looked
    /// at, unwrapped (a looped track counts on past its length).
    seen: f32,
    speed: f32,
    /// Its weight fading from `weight_from` to `weight` over `weight_fade`
    /// seconds from `weight_at`.
    weight: f32,
    weight_from: f32,
    weight_fade: f32,
    weight_at: f64,
    /// How far in it is, in seconds, as of `at`.
    position: f32,
    /// The game clock when `position` was last set.
    at: f64,
    playing: bool,
    /// How long fading in (when playing) or out (when stopping) takes.
    fade: f32,
    /// The clock when it started fading in or out.
    fade_from: f64,
    /// How much it showed then, 0 to 1, before its weight.
    level: f32,
    /// While stopping: it fades out and then is no longer drawn.
    stopping: bool,
    /// The address key of a file still on its way: `clip` is a stand-in.
    waiting: Option<String>,
}

impl Track {
    fn time(&self, now: f64) -> f32 {
        if self.playing { self.position + (now - self.at) as f32 * self.speed } else { self.position }
    }

    /// How far in it is, kept within the clip.
    fn place(&self, now: f64) -> f32 {
        let time = self.time(now);
        let length = self.clip.length;
        if self.looped { time.rem_euclid(length.max(1e-3)) } else { time.clamp(0.0, length) }
    }

    /// Whether it has run off the end (or the start, playing backwards).
    fn ran_out(&self, now: f64) -> bool {
        let time = self.time(now);
        !self.looped && if self.speed < 0.0 { time <= 0.0 } else { time >= self.clip.length }
    }

    /// How much of it shows now, 0 to 1, before its weight.
    fn shown(&self, now: f64) -> f32 {
        let faded =
            if self.fade > 0.0 { ((now - self.fade_from) as f32 / self.fade).clamp(0.0, 1.0) } else { 1.0 };
        if self.stopping {
            self.level * (1.0 - faded)
        } else if self.playing {
            self.level + (1.0 - self.level) * faded
        } else {
            0.0
        }
    }

    fn weight_now(&self, now: f64) -> f32 {
        let t = if self.weight_fade > 0.0 {
            ((now - self.weight_at) as f32 / self.weight_fade).clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.weight_from + (self.weight - self.weight_from) * t
    }

    fn fade_weight(&mut self, now: f64, weight: f32, fade: f32) {
        self.weight_from = self.weight_now(now);
        self.weight = weight;
        self.weight_fade = fade;
        self.weight_at = now;
    }

    /// How much of it shows now, 0 to 1.
    fn strength(&self, now: f64) -> f32 {
        self.shown(now) * self.weight_now(now).clamp(0.0, 1.0)
    }
}

/// Every loaded track.
#[derive(Default)]
pub(crate) struct Tracks {
    tracks: Vec<Track>,
    /// Which tracks (by place in `tracks`) belong to each humanoid, so
    /// posing one of hundreds of characters doesn't look through every
    /// track. Made again when the list changes (see [`Tracks::of`]).
    by_humanoid: std::cell::RefCell<ByHumanoid>,
    next: u64,
    /// How many script objects stand for each track.
    held: Held,
    /// Keyframe sequences by the id they were registered under (see
    /// [`id_key`]): the sequence, and the motion it was read as.
    sequences: std::collections::HashMap<String, (Option<InstanceId>, Rc<Motion>)>,
    /// How many sequences scripts have registered.
    temp: u64,
    /// Animation files looked for (see `crate::anim_files`).
    files: crate::anim_files::Files,
}

/// The order tracks are drawn in: `Core` under everything, then by number.
fn rank(priority: u32) -> i64 {
    if priority == CORE { -1 } else { i64::from(priority) }
}

#[derive(Default)]
struct ByHumanoid {
    /// The `tracks` it was made for: their count and the newest id then.
    made_for: (usize, u64),
    places: foldhash::HashMap<InstanceId, Vec<usize>>,
}

impl Tracks {
    /// The instances kept here by id: animations and characters of loaded
    /// tracks, registered sequences, and those read from files.
    pub(crate) fn named(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.tracks
            .iter()
            .flat_map(|t| [t.humanoid, t.animation])
            .chain(self.sequences.values().filter_map(|(sequence, _)| *sequence))
            .chain(self.files.holder())
    }

    fn of(&self, humanoid: InstanceId, mut visit: impl FnMut(&Track)) {
        let mut index = self.by_humanoid.borrow_mut();
        // Tracks are only ever added at the end (with a new id) or taken
        // out (making the list shorter), so these two tell a change.
        let now = (self.tracks.len(), self.tracks.last().map_or(0, |t| t.id));
        if index.made_for != now {
            index.made_for = now;
            index.places.clear();
            for (i, t) in self.tracks.iter().enumerate() {
                index.places.entry(t.humanoid).or_default().push(i);
            }
        }
        for track in index.places.get(&humanoid).into_iter().flatten().filter_map(|i| self.tracks.get(*i)) {
            visit(track);
        }
    }
}

// Behind a lock: a track's object may be collected by its VM while that
// VM runs in parallel (see crate::lanes).
type Held = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, u32>>>;

fn held_lock(held: &Held) -> std::sync::MutexGuard<'_, std::collections::HashMap<u64, u32>> {
    held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn with_track<R>(lua: &Lua, id: u64, f: impl FnOnce(&mut Track, f64) -> R) -> mlua::Result<R> {
    let host = host(lua);
    let now = host.clock.get();
    let mut tracks = host.animations.borrow_mut();
    let track = tracks
        .tracks
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or_else(|| runtime_err("that animation track is gone"))?;
    Ok(f(track, now))
}

/// A track, as scripts see it.
struct LuaTrack(u64, Held);

impl LuaTrack {
    fn new(id: u64, held: &Held) -> Self {
        *held_lock(held).entry(id).or_default() += 1;
        Self(id, held.clone())
    }
}

impl Drop for LuaTrack {
    fn drop(&mut self) {
        let mut held = held_lock(&self.1);
        if let Some(n) = held.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.0);
            }
        }
    }
}

impl UserData for LuaTrack {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(names::IS_PLAYING, |lua, this| {
            with_track(lua, this.0, |t, _| t.playing && !t.stopping)
        });
        fields.add_field_method_get(names::LENGTH, |lua, this| with_track(lua, this.0, |t, _| t.clip.length));
        fields.add_field_method_get(names::LOOPED, |lua, this| with_track(lua, this.0, |t, _| t.looped));
        fields.add_field_method_set(names::LOOPED, |lua, this, looped: bool| {
            with_track(lua, this.0, |t, _| t.looped = looped)
        });
        fields.add_field_method_get(names::SPEED, |lua, this| with_track(lua, this.0, |t, _| t.speed));
        fields.add_field_method_get(names::WEIGHT, |lua, this| {
            with_track(lua, this.0, |t, now| t.strength(now))
        });
        fields
            .add_field_method_get(names::WEIGHT_TARGET, |lua, this| with_track(lua, this.0, |t, _| t.weight));
        fields.add_field_method_get(names::TIME_POSITION, |lua, this| {
            with_track(lua, this.0, |t, now| t.place(now))
        });
        fields.add_field_method_set(names::TIME_POSITION, |lua, this, position: f32| {
            with_track(lua, this.0, |t, now| {
                let length = t.clip.length;
                t.position = if t.looped {
                    position.rem_euclid(length.max(1e-3))
                } else {
                    position.clamp(0.0, length)
                };
                t.at = now;
                t.seen = t.position;
            })
        });
        fields.add_field_method_get(names::NAME, |lua, this| {
            with_track(lua, this.0, |t, _| t.clip.name.clone())
        });
        fields.add_field_method_get(names::ANIMATION, |lua, this| {
            let animation = with_track(lua, this.0, |t, _| t.animation)?;
            push_instance(lua, animation)
        });
        fields
            .add_field_method_get(names::STOPPED, |_, this| Ok(Signal(SignalKind::AnimationStopped(this.0))));
        fields.add_field_method_get(names::ENDED, |lua, this| extra_member(lua, this.0, names::ENDED));
        fields.add_field_method_get(names::PRIORITY, |lua, this| extra_member(lua, this.0, names::PRIORITY));
        fields.add_field_method_set(names::PRIORITY, |lua, this, priority: Value| {
            if let Some(n) = enum_number(&priority) {
                with_track(lua, this.0, |t, _| t.priority = n)?;
            }
            extra(lua, this.0)?.raw_set(names::PRIORITY, priority)
        });
        fields.add_field_method_get(names::KEYFRAME_REACHED, |lua, this| {
            extra_member(lua, this.0, names::KEYFRAME_REACHED)
        });
        fields.add_field_method_get(names::DID_LOOP, |lua, this| extra_member(lua, this.0, names::DID_LOOP));
        fields.add_meta_field(MetaMethod::Type, names::TRACK_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        crate::lenient::add_object_members(methods, names::TRACK_TYPE_NAME, |t: &LuaTrack| {
            format!("track:{}", t.0)
        });
        methods.add_function(
            names::PLAY,
            |lua, (ud, fade, weight, speed): (mlua::AnyUserData, Option<f32>, Option<f32>, Option<f32>)| {
                let id = ud.borrow::<LuaTrack>()?.0;
                let (started, humanoid) = with_track(lua, id, |t, now| {
                    let started = !t.playing || t.stopping;
                    let fade = fade.unwrap_or(0.1).max(0.0);
                    if let Some(speed) = speed {
                        t.position = t.time(now);
                        t.at = now;
                        t.speed = speed;
                    }
                    let weight = weight.unwrap_or(1.0);
                    if started {
                        // Picked up again while fading out: it fades back in from there.
                        t.level = t.shown(now);
                        t.position = if t.speed < 0.0 { t.clip.length } else { 0.0 };
                        // So a keyframe or marker right at the start fires.
                        t.seen = t.position - 1e-4;
                        t.fade_weight(now, weight, 0.0);
                    } else {
                        t.level = t.shown(now);
                        t.position = t.time(now);
                        t.fade_weight(now, weight, fade);
                    }
                    t.at = now;
                    t.playing = true;
                    t.stopping = false;
                    t.fade = fade;
                    t.fade_from = now;
                    (started, t.humanoid)
                })?;
                if started {
                    let animators: Vec<InstanceId> = {
                        let host = host(lua);
                        let tree = host.tree.borrow();
                        tree.children(humanoid)
                            .map(|c| {
                                c.iter()
                                    .copied()
                                    .filter(|c| tree.class(*c) == Ok(ClassKind::Animator))
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    for owner in std::iter::once(humanoid).chain(animators) {
                        let args = MultiValue::from_iter([Value::UserData(ud.clone())]);
                        crate::lenient::fire_event(lua, owner, "AnimationPlayed", args)?;
                    }
                }
                Ok(())
            },
        );
        methods.add_method(names::STOP, |lua, this, fade: Option<f32>| {
            let was_playing = with_track(lua, this.0, |t, now| {
                let was = t.playing && !t.stopping;
                if was {
                    t.level = t.shown(now);
                    t.position = t.time(now);
                    t.at = now;
                    t.stopping = true;
                    t.fade = fade.unwrap_or(0.1).max(0.0);
                    t.fade_from = now;
                }
                was
            })?;
            if was_playing {
                fire(lua, SignalKind::AnimationStopped(this.0), || Ok(MultiValue::new()));
            }
            Ok(())
        });
        methods.add_method(names::ADJUST_SPEED, |lua, this, speed: Option<f32>| {
            with_track(lua, this.0, |t, now| {
                t.position = t.time(now);
                t.at = now;
                t.speed = speed.unwrap_or(1.0);
            })
        });
        methods.add_method(names::GET_MARKER_REACHED_SIGNAL, |lua, this, name: String| {
            let key = format!("marker:{name}");
            let t = extra(lua, this.0)?;
            if let Value::Nil = t.raw_get::<Value>(key.as_str())? {
                t.raw_set(key.as_str(), crate::lenient::new_signal(lua)?)?;
            }
            t.raw_get::<Value>(key.as_str())
        });
        methods.add_method(names::GET_TIME_OF_KEYFRAME, |lua, this, name: String| {
            with_track(lua, this.0, |t, _| {
                t.clip.keyframes.iter().find(|(_, n)| *n == name).map_or(0.0, |(time, _)| *time)
            })
        });
        methods.add_method(names::ADJUST_WEIGHT, |lua, this, (weight, fade): (Option<f32>, Option<f32>)| {
            with_track(lua, this.0, |t, now| {
                t.fade_weight(now, weight.unwrap_or(1.0), fade.unwrap_or(0.1).max(0.0));
            })
        });
    }
}

/// What a track plays when its animation is one playlibre can't fetch,
/// such as an `rbxassetid://` one kept online: nothing, for a second, so
/// scripts that play, wait for and stop it still run.
static SILENT: Clip = Clip { name: "Animation", length: 1.0, looped: false, legs: false, keys: &[] };

const EXTRA_KEY: &str = "playlibre.animation.extra";

/// A track's other members (its priority and events), kept in Lua.
fn extra(lua: &Lua, id: u64) -> mlua::Result<mlua::Table> {
    let all: mlua::Table = match lua.named_registry_value::<Value>(EXTRA_KEY)? {
        Value::Table(t) => t,
        _ => {
            let t = lua.create_table()?;
            lua.set_named_registry_value(EXTRA_KEY, t.clone())?;
            t
        }
    };
    if let Value::Table(t) = all.raw_get::<Value>(id)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    all.raw_set(id, t.clone())?;
    Ok(t)
}

/// A member of a track kept in Lua: its priority, or an event that fires
/// when markers or keyframes are reached (never, for playlibre's clips).
fn extra_member(lua: &Lua, id: u64, key: &str) -> mlua::Result<Value> {
    let t = extra(lua, id)?;
    let v: Value = t.raw_get(key)?;
    if !v.is_nil() {
        return Ok(v);
    }
    let made = match key {
        names::PRIORITY => {
            let priority = with_track(lua, id, |t, _| t.priority)?;
            let e: mlua::Table = lua.globals().get("Enum")?;
            let p: Value = e.get(names::PRIORITY_ENUM)?;
            match p {
                Value::Table(p) => mlua::ObjectLike::call_method(&p, names::FROM_VALUE, priority)?,
                Value::UserData(p) => mlua::ObjectLike::call_method(&p, names::FROM_VALUE, priority)?,
                _ => Value::Nil,
            }
        }
        names::KEYFRAME_REACHED | names::DID_LOOP | names::ENDED => crate::lenient::new_signal(lua)?,
        _ => return Err(runtime_err(format!("{key} is not a valid member of AnimationTrack"))),
    };
    t.raw_set(key, made.clone())?;
    Ok(made)
}

const LOAD_KEY: &str = "playlibre.animation.load";
const PLAYING_KEY: &str = "playlibre.animation.playing";
const BY_ID_KEY: &str = "playlibre.animation.by_id";

/// The humanoid an animator or humanoid plays animations for.
fn humanoid_of(lua: &Lua, id: InstanceId) -> mlua::Result<InstanceId> {
    let host = host(lua);
    let tree = host.tree.borrow();
    match tree.class(id) {
        Ok(ClassKind::Humanoid) => Ok(id),
        Ok(ClassKind::Animator)
            if tree.parent(id).ok().flatten().is_some_and(|p| tree.class(p) == Ok(ClassKind::Humanoid)) =>
        {
            Ok(tree.parent(id).ok().flatten().unwrap_or(id))
        }
        // An animation controller animates a model without a humanoid.
        Ok(ClassKind::Other) if is_controller(&tree, id) => Ok(id),
        Ok(ClassKind::Animator) => tree
            .parent(id)
            .ok()
            .flatten()
            .filter(|p| is_controller(&tree, *p))
            .ok_or_else(|| runtime_err("an Animator plays animations when it's inside a Humanoid")),
        _ => Err(runtime_err("LoadAnimation is for an Animator or a Humanoid")),
    }
}

fn is_controller(tree: &playlibre_instance::InstanceTree, id: InstanceId) -> bool {
    matches!(tree.get(id, Property::OtherClass), Ok(PropertyValue::String(c)) if c == "AnimationController")
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let load = lua.create_function(|lua, (this, animation): (Value, Value)| {
        let this = as_instance(&this)
            .ok_or_else(|| runtime_err("call it with a colon, like animator:LoadAnimation(a)"))?;
        let humanoid = humanoid_of(lua, this)?;
        let animation =
            as_instance(&animation).ok_or_else(|| runtime_err("LoadAnimation expects an Animation"))?;
        require_class(lua, animation, ClassKind::Animation, names::LOAD_ANIMATION)?;
        let (clip, waiting) = motion_for(lua, animation)?;
        let host = host(lua);
        let now = host.clock.get();
        let mut tracks = host.animations.borrow_mut();
        tracks.next += 1;
        let id = tracks.next;
        tracks.tracks.push(Track {
            id,
            humanoid,
            animation,
            looped: clip.looped,
            priority: clip.priority,
            seen: 0.0,
            clip,
            speed: 1.0,
            weight: 1.0,
            weight_from: 1.0,
            weight_fade: 0.0,
            weight_at: now,
            position: 0.0,
            at: now,
            playing: false,
            fade: 0.0,
            fade_from: now,
            level: 0.0,
            stopping: false,
            waiting,
        });
        Ok(LuaTrack::new(id, &tracks.held))
    })?;
    lua.set_named_registry_value(LOAD_KEY, load)?;
    let playing = lua.create_function(|lua, this: Value| {
        let this = as_instance(&this).ok_or_else(|| runtime_err("call it with a colon"))?;
        let humanoid = humanoid_of(lua, this)?;
        let host = host(lua);
        let tracks = host.animations.borrow();
        let ids: Vec<u64> = tracks
            .tracks
            .iter()
            .filter(|t| t.humanoid == humanoid && t.playing && !t.stopping)
            .map(|t| t.id)
            .collect();
        Ok(ids.into_iter().map(|id| LuaTrack::new(id, &tracks.held)).collect::<Vec<_>>())
    })?;
    lua.set_named_registry_value(PLAYING_KEY, playing)?;
    let by_id = lua.create_function(|lua, (this, id): (Value, String)| {
        let this = as_instance(&this).ok_or_else(|| runtime_err("call it with a colon"))?;
        let humanoid = humanoid_of(lua, this)?;
        let host = host(lua);
        let tree = host.tree.borrow();
        let tracks = host.animations.borrow();
        let found = tracks.tracks.iter().find(|t| {
            t.humanoid == humanoid
                && tree.get_string(t.animation, Property::AnimationId).is_some_and(|a| a.trim() == id.trim())
        });
        Ok(found.map(|t| LuaTrack::new(t.id, &tracks.held)))
    })?;
    lua.set_named_registry_value(BY_ID_KEY, by_id)?;
    Ok(())
}

/// The layer's hooks for `KeyframeSequenceProvider`: registering a
/// sequence gives an id an animation can play it by, and that id gives
/// the sequence back.
pub(crate) fn install_layer(lua: &Lua, layer: &mlua::Table) -> mlua::Result<()> {
    layer.set(
        names::REGISTER_SEQUENCE,
        lua.create_function(|lua, sequence: Value| {
            let sequence = as_instance(&sequence)
                .ok_or_else(|| runtime_err("RegisterKeyframeSequence expects a KeyframeSequence"))?;
            let motion = Rc::new(from_sequence(lua, sequence)?);
            let host = host(lua);
            let mut tracks = host.animations.borrow_mut();
            let id = format!("{}{}", names::TEMP_ID, tracks.temp);
            tracks.temp += 1;
            tracks.sequences.insert(id_key(&id), (Some(sequence), motion));
            Ok(id)
        })?,
    )?;
    layer.set(
        names::REGISTERED_SEQUENCE,
        lua.create_function(|lua, id: String| {
            let found = host(lua).animations.borrow().sequences.get(&id_key(&id)).and_then(|s| s.0);
            let Some(sequence) = found else { return Ok(Value::Nil) };
            if host(lua).tree.borrow().is_destroyed(sequence) != Ok(false) {
                return Ok(Value::Nil);
            }
            Ok(Value::UserData(push_instance(lua, sequence)?))
        })?,
    )?;
    Ok(())
}

/// Makes `id` (an asset id such as `rbxassetid://123`, or any other) play
/// the keyframe sequence `sequence`, as it is now.
pub(crate) fn register(lua: &Lua, id: &str, sequence: InstanceId) -> mlua::Result<()> {
    let motion = Rc::new(from_sequence(lua, sequence)?);
    host(lua).animations.borrow_mut().sequences.insert(id_key(id), (Some(sequence), motion));
    Ok(())
}

/// What an `Animation` plays (see the top of this file), and the address
/// key of its file if that is still on its way.
fn motion_for(lua: &Lua, animation: InstanceId) -> mlua::Result<(Rc<Motion>, Option<String>)> {
    let host = host(lua);
    let (id, own_name, holder_name) = {
        let tree = host.tree.borrow();
        let id = match tree.get(animation, Property::AnimationId) {
            Ok(PropertyValue::String(s)) => s,
            _ => String::new(),
        };
        let name = |i: InstanceId| match tree.get(i, Property::Name) {
            Ok(PropertyValue::String(s)) => s.to_ascii_lowercase(),
            _ => String::new(),
        };
        let holder = tree.parent(animation).ok().flatten().map(name).unwrap_or_default();
        (id, name(animation), holder)
    };
    if let Some(clip) = clip(&id) {
        return Ok((Rc::new(Motion::built_in(clip)), None));
    }
    // A built-in name that isn't one is a mistake worth saying.
    if playlibre_instance::animation::built_in_name(&id).is_some() {
        return Err(runtime_err(format!(
            "there is no animation {id:?}; built-in ones are playlibre://wave, cheer, point, nod, shake, jacks, dance, jump, fall, climb, hold, laugh, idle, walk, run, sit, swim and swimidle"
        )));
    }
    if let Some((_, motion)) = host.animations.borrow().sequences.get(&id_key(&id)) {
        return Ok((motion.clone(), None));
    }
    let waiting = match from_file(lua, &id, false) {
        Lookup::Motion(motion) => return Ok((motion, None)),
        Lookup::Waiting => Some(id_key(&id)),
        Lookup::Missing => None,
    };
    let by_name = names::BY_NAME
        .iter()
        .find(|(n, _)| *n == own_name || *n == holder_name)
        .and_then(|(_, built_in)| clip(&format!("{}{built_in}", playlibre_instance::animation::BUILT_IN)));
    Ok((Rc::new(Motion::built_in(by_name.unwrap_or(&SILENT))), waiting))
}

enum Lookup {
    Motion(Rc<Motion>),
    Waiting,
    Missing,
}

/// The game's animation file for address `id`, read and registered.
fn from_file(lua: &Lua, id: &str, again: bool) -> Lookup {
    use crate::anim_files::Found;
    if id.trim().is_empty() {
        return Lookup::Missing;
    }
    let host = host(lua);
    let key = id_key(id);
    let now = host.clock.get();
    let found = {
        let files = &mut host.animations.borrow_mut().files;
        match host.tree.try_borrow_mut() {
            Ok(mut tree) => files.find(&mut tree, id, &key, now, again),
            Err(_) => files.later(id, &key, now),
        }
    };
    match found {
        Found::Sequence(sequence) => match from_sequence(lua, sequence) {
            Ok(motion) => {
                let motion = Rc::new(motion);
                host.animations.borrow_mut().sequences.insert(key, (Some(sequence), motion.clone()));
                Lookup::Motion(motion)
            }
            Err(_) => Lookup::Missing,
        },
        Found::Waiting => Lookup::Waiting,
        Found::Missing => Lookup::Missing,
    }
}

/// Looks again for files still on their way, and starts fetching the ones
/// the workspace lists. Tracks whose file arrived play it from where they
/// are, rather than their stand-in.
fn look_for_files(lua: &Lua) {
    let host = host(lua);
    let now = host.clock.get();
    let ids: Vec<String> = {
        let mut tracks = host.animations.borrow_mut();
        if !tracks.files.due(now) {
            return;
        }
        let tree = host.tree.borrow();
        let mut ids = tracks.files.new_listed(&tree);
        ids.retain(|key| !tracks.sequences.contains_key(key));
        ids.extend(tracks.files.waiting.values().map(|(id, _)| id.clone()));
        ids
    };
    for id in ids {
        let Lookup::Motion(motion) = from_file(lua, &id, true) else { continue };
        let key = id_key(&id);
        let mut tracks = host.animations.borrow_mut();
        for t in tracks.tracks.iter_mut().filter(|t| t.waiting.as_deref() == Some(key.as_str())) {
            // What a script set stays; what came from the stand-in follows the file.
            if t.looped == t.clip.looped {
                t.looped = motion.looped;
            }
            if t.priority == t.clip.priority {
                t.priority = motion.priority;
            }
            t.clip = motion.clone();
            t.waiting = None;
        }
    }
}

/// An animator's (or humanoid's) animation methods.
pub(crate) fn index(lua: &Lua, id: InstanceId, class: ClassKind, key: &str) -> mlua::Result<Option<Value>> {
    let animates = match class {
        ClassKind::Animator | ClassKind::Humanoid => true,
        ClassKind::Other => is_controller(&host(lua).tree.borrow(), id),
        _ => false,
    };
    if !animates {
        return Ok(None);
    }
    match key {
        names::LOAD_ANIMATION => Ok(Some(lua.named_registry_value(LOAD_KEY)?)),
        names::GET_PLAYING_ANIMATION_TRACKS => Ok(Some(lua.named_registry_value(PLAYING_KEY)?)),
        "GetTrackByAnimationId" => Ok(Some(lua.named_registry_value(BY_ID_KEY)?)),
        _ => Ok(None),
    }
}

/// Ends tracks that ran out, firing their `Stopped`, and forgets tracks
/// whose humanoid is gone or that no script holds and aren't playing.
pub(crate) fn step(lua: &Lua) {
    look_for_files(lua);
    let mut forgotten = Vec::new();
    let mut reached = Vec::new();
    let mut finished = Vec::new();
    let ended: Vec<u64> = {
        let host = host(lua);
        let now = host.clock.get();
        let tree = host.tree.borrow();
        let mut tracks = host.animations.borrow_mut();
        let held = tracks.held.clone();
        let held = held_lock(&held);
        tracks.tracks.retain(|t| {
            let keep = tree.is_destroyed(t.humanoid) == Ok(false)
                && (t.playing || t.stopping || held.contains_key(&t.id));
            if !keep {
                forgotten.push(t.id);
            }
            keep
        });
        let mut ended = Vec::new();
        for t in &mut tracks.tracks {
            if t.playing && !t.stopping {
                reached_since(t, now, &mut reached);
            }
            if t.playing && !t.stopping && t.ran_out(now) {
                t.position = t.place(now);
                t.at = now;
                t.stopping = true;
                t.level = t.shown(now);
                t.fade = 0.0;
                t.fade_from = now;
                ended.push(t.id);
            }
            // Fully faded out: stopped.
            if t.stopping && t.shown(now) <= 0.0 {
                t.playing = false;
                t.stopping = false;
                finished.push(t.id);
            }
        }
        ended
    };
    for (id, what) in reached {
        let Ok(t) = extra(lua, id) else { continue };
        let (key, arg) = match what {
            Reached::Keyframe(name) => (names::KEYFRAME_REACHED.to_owned(), Some(name)),
            Reached::Marker(name, value) => (format!("marker:{name}"), Some(value)),
            Reached::Loop => (names::DID_LOOP.to_owned(), None),
        };
        // Only events a script asked for were made, so only they fire.
        if let Ok(Value::Table(signal)) = t.raw_get::<Value>(key.as_str()) {
            let _ = mlua::ObjectLike::call_method::<()>(&signal, names::FIRE, arg);
        }
    }
    for id in ended {
        fire(lua, SignalKind::AnimationStopped(id), || Ok(MultiValue::new()));
    }
    for id in finished {
        if let Ok(t) = extra(lua, id)
            && let Ok(Value::Table(signal)) = t.raw_get::<Value>(names::ENDED)
        {
            let _ = mlua::ObjectLike::call_method::<()>(&signal, names::FIRE, ());
        }
    }
    if !forgotten.is_empty() {
        if let Ok(Value::Table(all)) = lua.named_registry_value::<Value>(EXTRA_KEY) {
            for id in &forgotten {
                let _ = all.raw_set(*id, Value::Nil);
            }
        }
        let forgotten: std::collections::HashSet<u64> = forgotten.into_iter().collect();
        crate::bindings::disconnect_where(
            lua,
            |s| matches!(s, SignalKind::AnimationStopped(id) if forgotten.contains(&id)),
        );
    }
}

/// Something a track passed while playing.
enum Reached {
    Keyframe(String),
    Marker(String, String),
    Loop,
}

/// What `t` passed since it was last looked at, up to now.
fn reached_since(t: &mut Track, now: f64, out: &mut Vec<(u64, Reached)>) {
    let clip = t.clip.clone();
    let length = clip.length;
    let mut to = t.time(now);
    if !t.looped {
        to = to.min(length);
    }
    let from = t.seen;
    t.seen = to;
    if to <= from || (clip.keyframes.is_empty() && clip.markers.is_empty() && !t.looped) {
        return;
    }
    // Each time round a looped track, and at most a few, for a long frame.
    let rounds: Vec<f32> = if t.looped && length > 1e-3 {
        let first = (from / length).floor().max(0.0) as i64;
        let last = (to / length).floor() as i64;
        (first..=last.min(first + 4)).map(|r| r as f32 * length).collect()
    } else {
        vec![0.0]
    };
    for start in rounds {
        if start > 0.0 && start > from && start <= to {
            out.push((t.id, Reached::Loop));
        }
        let passed = |time: f32| {
            let at = start + time;
            at > from && at <= to
        };
        let mut found: Vec<(f32, Reached)> = Vec::new();
        for (time, name) in &clip.keyframes {
            if passed(*time) {
                found.push((*time, Reached::Keyframe(name.clone())));
            }
        }
        for (time, name, value) in &clip.markers {
            if passed(*time) {
                found.push((*time, Reached::Marker(name.clone(), value.clone())));
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(found.into_iter().map(|(_, r)| (t.id, r)));
    }
}

fn layers(lua: &Lua, humanoid: InstanceId) -> Layers {
    let host = host(lua);
    let now = host.clock.get();
    let mut layers = Layers::new();
    host.animations.borrow().of(humanoid, |t| {
        let weight = if t.clip.is_still() { 0.0 } else { t.strength(now) };
        if weight > 0.0 {
            layers.push(Layer {
                rank: rank(t.priority),
                weight,
                pose: t.clip.sample(t.place(now)),
                moves: t.clip.moves,
            });
        }
    });
    layers
}

/// How the animations playing on `humanoid` turn its limbs now, and
/// whether they move the legs. `None` while none are playing.
pub(crate) fn pose_for(lua: &Lua, humanoid: InstanceId) -> Option<(Pose, bool)> {
    let mut layers = layers(lua, humanoid);
    if layers.is_empty() {
        return None;
    }
    let legs = layers.iter().any(Layer::legs);
    Some((blend(Pose::default(), &mut layers), legs))
}

/// The animations playing on `humanoid` over `base`. `None` while none are playing.
pub(crate) fn pose_over(lua: &Lua, humanoid: InstanceId, base: Pose) -> Option<Pose> {
    let mut layers = layers(lua, humanoid);
    (!layers.is_empty()).then(|| blend(base, &mut layers))
}

pub fn sample_clip(clip: &Clip, time: f32, base: Pose) -> Option<Pose> {
    let layer = Layer { rank: 0, weight: 1.0, pose: clip.sample(time), moves: clip_moves(clip) };
    (!clip.keys.is_empty()).then(|| blend(base, &mut [layer]))
}

/// See [`crate::ScriptRuntime::sample_animation`].
pub(crate) fn sample(lua: &Lua, id: &str, time: f32, base: Pose) -> Option<(Pose, f32)> {
    if let Some(clip) = clip(id) {
        return sample_clip(clip, time, base).map(|p| (p, clip.length));
    }
    let known = host(lua).animations.borrow().sequences.get(&id_key(id)).map(|s| s.1.clone());
    let motion = match known {
        Some(motion) => motion,
        None => match from_file(lua, id, false) {
            Lookup::Motion(motion) => motion,
            Lookup::Waiting | Lookup::Missing => return None,
        },
    };
    if motion.is_still() {
        return None;
    }
    let mut layer = [Layer { rank: 0, weight: 1.0, pose: motion.sample(time), moves: motion.moves }];
    Some((blend(base, &mut layer), motion.length))
}
