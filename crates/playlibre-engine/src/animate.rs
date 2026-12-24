//! What a character does by itself as it idles, walks, jumps, falls,
//! climbs, swims and sits, played from the animations its `Animate`
//! script keeps, as on the reference platform.

use playlibre_instance::animation::{BUILT_IN, Limb, Pose, mix_pose};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::ScriptRuntime;

pub(crate) const SCRIPT: &str = "Animate";

/// The values the script keeps: the value's name, its animation's name,
/// and the built-in clip it plays.
pub const DEFAULTS: &[(&str, &str, &str)] = &[
    ("idle", "Animation1", "idle"),
    ("walk", "WalkAnim", "walk"),
    ("run", "RunAnim", "run"),
    ("jump", "JumpAnim", "jump"),
    ("fall", "FallAnim", "fall"),
    ("climb", "ClimbAnim", "climb"),
    ("sit", "SitAnim", "sit"),
    ("swim", "Swim", "swim"),
    ("swimidle", "SwimIdle", "swimidle"),
    ("toolnone", "ToolNoneAnim", "hold"),
    ("wave", "WaveAnim", "wave"),
    ("point", "PointAnim", "point"),
    ("dance", "Animation1", "dance"),
    ("laugh", "LaughAnim", "laugh"),
    ("cheer", "CheerAnim", "cheer"),
];

/// Seconds the jump plays before the fall.
const JUMP_TIME: f32 = 0.3;
const FADE: f32 = 0.1;
const FALL_FADE: f32 = 0.3;
/// Seconds off the ground before stepping off something counts as falling.
const FALL_AFTER: f32 = 0.2;
/// Walking speed at which a walk plays at its own speed.
const WALK_RATE: f32 = 14.5;
/// The fastest a walk plays: faster, its steps blur into a flicker.
const MOST_WALK_SPEED: f32 = 3.0;
const MOST_WALK_STEP: f32 = 0.1;
/// Walking speeds that start and stop a walk: apart, so a speed that
/// wobbles around one doesn't flick between walking and standing.
const WALK_FROM: f32 = 0.5;
const WALK_UNTIL: f32 = 0.1;
const CLIMB_RATE: f32 = 12.0;

fn make(tree: &mut InstanceTree, class: ClassKind, name: &str, parent: InstanceId) -> Option<InstanceId> {
    let id = tree.create(class, name).ok()?;
    tree.set_parent(id, Some(parent)).ok()?;
    Some(id)
}

/// Gives `model` its `Animate` script.
pub fn add_script(tree: &mut InstanceTree, model: InstanceId) {
    let Some(script) = make(tree, ClassKind::LocalScript, SCRIPT, model) else { return };
    for (value, name, clip) in DEFAULTS {
        let Some(holder) = make(tree, ClassKind::StringValue, value, script) else { continue };
        if let Some(anim) = make(tree, ClassKind::Animation, name, holder) {
            let _ = tree.set(anim, Property::AnimationId, PropertyValue::String(format!("{BUILT_IN}{clip}")));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Move {
    #[default]
    Idle,
    Walk,
    Jump,
    Fall,
    Climb,
    Swim,
    SwimIdle,
    Sit,
}

impl Move {
    fn value(self) -> &'static str {
        match self {
            Move::Idle => "idle",
            Move::Walk => "walk",
            Move::Jump => "jump",
            Move::Fall => "fall",
            Move::Climb => "climb",
            Move::Swim => "swim",
            Move::SwimIdle => "swimidle",
            Move::Sit => "sit",
        }
    }
}

/// How the character moves this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Frame {
    pub grounded: bool,
    pub jumped: bool,
    pub climbing: bool,
    pub wet: bool,
    pub sitting: bool,
    /// Across the ground, studs a second.
    pub speed: f32,
    /// Up, studs a second.
    pub rise: f32,
    pub dt: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Moves {
    now: Move,
    time: f32,
    /// Moves fading out, oldest first: which, how far in, and how much
    /// each shows before the new one's fade.
    from: smallvec::SmallVec<[(Move, f32, f32); 3]>,
    fade: f32,
    faded: f32,
    air: f32,
    jump_left: f32,
}

impl Moves {
    pub fn now(&self) -> Move {
        self.now
    }

    pub fn step(&mut self, f: Frame) {
        if f.jumped {
            self.jump_left = JUMP_TIME;
        }
        self.jump_left = (self.jump_left - f.dt).max(0.0);
        self.air = if f.grounded { 0.0 } else { self.air + f.dt };
        let next = if f.sitting {
            Move::Sit
        } else if f.climbing {
            Move::Climb
        } else if f.wet {
            if f.speed > 1.0 { Move::Swim } else { Move::SwimIdle }
        } else if !f.grounded && self.jump_left > 0.0 {
            Move::Jump
        } else if !f.grounded && (self.air > FALL_AFTER || self.now == Move::Jump || self.now == Move::Fall) {
            Move::Fall
        } else if f.speed > if self.now == Move::Walk { WALK_UNTIL } else { WALK_FROM } {
            Move::Walk
        } else {
            Move::Idle
        };
        for (_, t, _) in &mut self.from {
            *t += f.dt;
        }
        if self.faded >= self.fade {
            self.from.clear();
        }
        if next != self.now {
            let shown = self.shown();
            for (_, _, w) in &mut self.from {
                *w *= 1.0 - shown;
            }
            self.from.retain(|f| f.2 > 0.01);
            if self.from.len() == self.from.inline_size() {
                self.from.remove(0);
            }
            self.from.push((self.now, self.time, shown));
            self.now = next;
            self.time = 0.0;
            self.faded = 0.0;
            self.fade = if next == Move::Fall { FALL_FADE } else { FADE };
        }
        self.faded += f.dt;
        let rate = match self.now {
            Move::Walk => (f.speed / WALK_RATE).min(MOST_WALK_SPEED),
            Move::Climb => f.rise / CLIMB_RATE,
            _ => 1.0,
        };
        let step = f.dt * rate;
        self.time += if self.now == Move::Walk { step.min(MOST_WALK_STEP) } else { step };
    }

    fn shown(&self) -> f32 {
        if self.fade > 0.0 { (self.faded / self.fade).clamp(0.0, 1.0) } else { 1.0 }
    }

    /// `base` (the walk) with the character's own moves over it, and its
    /// tool held out if it has one.
    pub fn pose(
        &self,
        tree: &InstanceTree,
        runtime: &ScriptRuntime,
        model: InstanceId,
        base: Pose,
        holding: bool,
    ) -> Pose {
        let source = source(tree, model);
        let mut out = base;
        if source != Source::Off {
            let sample = |m: Move, t: f32| play(tree, runtime, source, m.value(), t, base);
            let w = self.shown();
            if w < 1.0 {
                for &(m, t, was) in &self.from {
                    if let Some(p) = sample(m, t) {
                        out = mix_pose(out, p, was * (1.0 - w));
                    }
                }
            }
            if let Some(p) = sample(self.now, self.time) {
                out = mix_pose(out, p, w);
            }
        }
        if !holding {
            return out;
        }
        if let Some(id) = own_id(tree, source, "toolnone")
            && let Some((p, _)) = runtime.sample_animation(id, 0.0, out)
        {
            return p;
        }
        Pose { right_arm: Limb { swing: 90.0, out: 0.0 }, ..out }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Defaults,
    Script(InstanceId),
    Off,
}

fn source(tree: &InstanceTree, model: InstanceId) -> Source {
    match tree.find_first_child(model, SCRIPT) {
        Ok(Some(s)) if tree.get_bool(s, Property::Disabled) == Some(true) => Source::Off,
        Ok(Some(s)) => Source::Script(s),
        _ => Source::Defaults,
    }
}

fn default_clip(value: &str) -> &str {
    DEFAULTS.iter().find(|d| d.0 == value).map_or(value, |d| d.2)
}

fn own_id<'a>(tree: &'a InstanceTree, source: Source, value: &str) -> Option<&'a str> {
    let Source::Script(script) = source else { return None };
    let holder = tree.find_first_child(script, value).ok().flatten()?;
    let anim = tree.children(holder).ok()?.iter().find(|c| tree.class(**c) == Ok(ClassKind::Animation))?;
    let id = tree.get_str(*anim, Property::AnimationId)?;
    let usual = id.trim().is_empty() || id.strip_prefix(BUILT_IN) == Some(default_clip(value));
    (!usual).then_some(id)
}

/// The move kept under `value`, `time` seconds in, over `base`. `None`
/// leaves `base` as it is: the walk and sitting are the body's own.
fn play(
    tree: &InstanceTree,
    runtime: &ScriptRuntime,
    source: Source,
    value: &str,
    time: f32,
    base: Pose,
) -> Option<Pose> {
    if let Some(id) = own_id(tree, source, value)
        && let Some((p, _)) = runtime.sample_animation(id, time, base)
    {
        return Some(p);
    }
    if matches!(value, "walk" | "sit") {
        return None;
    }
    let clip = playlibre_instance::animation::clip_named(default_clip(value))?;
    playlibre_script::sample_clip(clip, time, base)
}
