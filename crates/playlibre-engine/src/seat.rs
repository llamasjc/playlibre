//! Seats and vehicles. A character that touches a `Seat` or `VehicleSeat`
//! sits in it: it is held on the seat (moving with it) until it jumps
//! (unless its `JumpPower` is 0), a script sets `Humanoid.Sit` to false, or the seat goes away. While the
//! player sits in a vehicle seat, the movement keys and sticks set its
//! `ThrottleFloat` and `SteerFloat` (and so the rounded `Throttle` and
//! `Steer`), and every vehicle seat drives the assembly it is welded into.

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3};

use crate::character::{BODY_SIZE, Body, Character, CharacterInput};
use crate::physics::Physics;
use crate::weld;

/// How long after getting up before a character can sit again, in seconds.
pub const SIT_COOLDOWN: f32 = 1.0;
/// How far the character's middle sits above the seat's top.
const SIT_HEIGHT: f32 = BODY_SIZE.y / 2.0 - 2.0;

/// Who sits where.
#[derive(Debug, Default)]
pub struct Seating {
    seat: Option<InstanceId>,
    cooldown: f32,
}

/// A change in who sits where, for the `Seated` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatChange {
    pub humanoid: InstanceId,
    pub seat: Option<InstanceId>,
}

fn usable(tree: &InstanceTree, seat: InstanceId) -> bool {
    tree.class(seat).is_ok_and(|c| c.is_seat())
        && !tree.is_destroyed(seat).unwrap_or(true)
        && tree.is_descendant_of(seat, tree.workspace()).unwrap_or(false)
        && tree.get_bool(seat, Property::Disabled) != Some(true)
}

/// The seat's forward direction, flat on the ground.
fn forward(tree: &InstanceTree, seat: InstanceId) -> Vec3 {
    let o = tree.get_vec3(seat, Property::Orientation).unwrap_or_default();
    let f = Rotation::from_orientation(o).apply(Vec3::new(0.0, 0.0, -1.0));
    let flat = Vec3::new(f.x, 0.0, f.z).normalize_or_zero();
    if flat == Vec3::ZERO { Vec3::new(0.0, 0.0, -1.0) } else { flat }
}

/// Where a character sitting on `seat` has its root, and how that is turned.
pub(crate) fn place_on(tree: &InstanceTree, seat: InstanceId) -> Option<(Vec3, Vec3)> {
    let (pos, size) = (tree.get_vec3(seat, Property::Position)?, tree.get_vec3(seat, Property::Size)?);
    let o = tree.get_vec3(seat, Property::Orientation).unwrap_or_default();
    let up = Rotation::from_orientation(o).apply(Vec3::new(0.0, size.y / 2.0 + SIT_HEIGHT, 0.0));
    Some((pos + up, Vec3::new(0.0, o.y, 0.0)))
}

/// Sets a vehicle seat's `ThrottleFloat` and `SteerFloat`.
pub(crate) fn set_controls(tree: &mut InstanceTree, seat: InstanceId, throttle: f32, steer: f32) {
    // The float versions take a stick's part-way pushes as they are;
    // the whole-number `Throttle` and `Steer` follow them, rounded.
    for (property, value) in [(Property::ThrottleFloat, throttle), (Property::SteerFloat, steer)] {
        if tree.get_number(seat, property) != Some(value as f64) {
            let _ = tree.set(seat, property, PropertyValue::Number(value as f64));
        }
    }
}

/// A driver's throttle and steer, each -1 to 1, from what they press:
/// the keys and sticks as they are (part-way pushes stay part way), or,
/// when only a direction comes (a script's `Move`), how far that direction
/// lies ahead of and to the right of the seat.
pub fn vehicle_input(tree: &InstanceTree, seat: InstanceId, input: &CharacterInput) -> (f32, f32) {
    let (throttle, steer) = (input.throttle.clamp(-1.0, 1.0), input.steer.clamp(-1.0, 1.0));
    if throttle != 0.0 || steer != 0.0 || input.move_dir == Vec3::ZERO {
        return (throttle, steer);
    }
    let f = forward(tree, seat);
    let right = Vec3::new(-f.z, 0.0, f.x);
    let flat = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
    (flat.dot(f).clamp(-1.0, 1.0), flat.dot(right).clamp(-1.0, 1.0))
}

impl Seating {
    /// The seat the player's character is in.
    pub fn seat(&self) -> Option<InstanceId> {
        self.seat
    }

    /// Sits `character` in `seat` if it's free.
    pub fn sit(
        &mut self,
        tree: &mut InstanceTree,
        character: Character,
        seat: InstanceId,
    ) -> Option<SeatChange> {
        if self.seat.is_some() || !usable(tree, seat) || tree.get_ref(seat, Property::Occupant).is_some() {
            return None;
        }
        self.seat = Some(seat);
        let _ = tree.set(seat, Property::Occupant, PropertyValue::Ref(Some(character.humanoid)));
        let _ = tree.set(character.humanoid, Property::Sit, PropertyValue::Bool(true));
        let _ = tree.set(character.humanoid, Property::SeatPart, PropertyValue::Ref(Some(seat)));
        Some(SeatChange { humanoid: character.humanoid, seat: Some(seat) })
    }

    /// Gets the character up, if it's sitting.
    pub fn stand(&mut self, tree: &mut InstanceTree, character: Character) -> Option<SeatChange> {
        let seat = self.seat.take()?;
        self.cooldown = SIT_COOLDOWN;
        if tree.exists(seat) && !tree.is_destroyed(seat).unwrap_or(true) {
            let _ = tree.set(seat, Property::Occupant, PropertyValue::Ref(None));
            if tree.class(seat) == Ok(ClassKind::VehicleSeat) {
                let _ = tree.set(seat, Property::ThrottleFloat, PropertyValue::Number(0.0));
                let _ = tree.set(seat, Property::SteerFloat, PropertyValue::Number(0.0));
            }
        }
        if tree.exists(character.humanoid) && !tree.is_destroyed(character.humanoid).unwrap_or(true) {
            let _ = tree.set(character.humanoid, Property::Sit, PropertyValue::Bool(false));
            let _ = tree.set(character.humanoid, Property::SeatPart, PropertyValue::Ref(None));
        }
        Some(SeatChange { humanoid: character.humanoid, seat: None })
    }

    /// Before physics: gets up when the character jumps or a script says
    /// so, turns the movement keys into the vehicle's throttle and steer,
    /// and returns the input the character itself should get (none while
    /// sitting) plus any change in seating.
    pub fn before_physics(
        &mut self,
        tree: &mut InstanceTree,
        character: Option<Character>,
        input: CharacterInput,
        dt: f32,
    ) -> (CharacterInput, Option<SeatChange>) {
        self.cooldown = (self.cooldown - dt).max(0.0);
        let (Some(character), Some(seat)) = (character, self.seat) else { return (input, None) };
        let alive = !character.is_dead(tree);
        let told_to_stand = tree.get_bool(character.humanoid, Property::Sit) == Some(false);
        // A humanoid that can't jump can't jump out of its seat either, so a
        // game can keep players in their karts and use Space for itself.
        let can_hop_out = tree.get_number(character.humanoid, Property::JumpPower).is_none_or(|p| p > 0.0);
        let input = CharacterInput { jump: input.jump && can_hop_out, ..input };
        if !alive || !usable(tree, seat) || told_to_stand || input.jump {
            let change = self.stand(tree, character);
            // Jump clear of the seat.
            let up = if alive && input.jump {
                if let Some(pos) = tree.get_vec3(character.root, Property::Position) {
                    let _ = tree.set(
                        character.root,
                        Property::Position,
                        PropertyValue::Vec3(pos + Vec3::new(0.0, 1.0, 0.0)),
                    );
                }
                CharacterInput { jump: true, ..Default::default() }
            } else {
                CharacterInput::default()
            };
            return (up, change);
        }
        if tree.class(seat) == Ok(ClassKind::VehicleSeat) {
            let (throttle, steer) = vehicle_input(tree, seat, &input);
            set_controls(tree, seat, throttle, steer);
        }
        (CharacterInput::default(), None)
    }

    /// Holds the sitting character still during the physics step.
    pub fn hold(&self, physics: &mut Physics, welds: &weld::Welds, character: Option<Character>) {
        let (Some(character), Some(seat)) = (character, self.seat) else { return };
        let root = welds.root_for(seat);
        let mut parts: Vec<InstanceId> = welds.carried_by(root).collect();
        parts.push(root);
        physics.carry(character.root, &parts);
    }

    /// After physics: puts the sitting character on its seat.
    pub fn after_physics(&self, tree: &mut InstanceTree, character: Option<Character>, body: &mut Body) {
        let (Some(character), Some(seat)) = (character, self.seat) else { return };
        let Some((pos, facing)) = place_on(tree, seat) else { return };
        let _ = tree.set(character.root, Property::Position, PropertyValue::Vec3(pos));
        let _ = tree.set(character.root, Property::Orientation, PropertyValue::Vec3(facing));
        character.follow(tree, body);
    }

    /// Whether the character may sit down now (it isn't sitting and didn't just get up).
    pub fn can_sit(&self) -> bool {
        self.seat.is_none() && self.cooldown <= 0.0
    }
}

/// How sharply a vehicle turns at full steer and `TurnSpeed` 1, in
/// radians a second once it's going at least [`FULL_TURN_SPEED`].
pub const TURN_RATE: f32 = 2.2;
/// From this speed (studs a second) up, steering turns at its full rate;
/// slower, it turns less, so a parked vehicle doesn't spin on the spot.
pub const FULL_TURN_SPEED: f32 = 5.0;

/// Drives every vehicle seat's assembly by its `ThrottleFloat` and `SteerFloat`:
/// speeds it up along the seat's front toward `MaxSpeed` (as fast as its
/// `Torque` allows), brakes hard when the throttle is against the way it
/// rolls, grips the ground so it doesn't slide sideways, and turns it at up
/// to `TurnSpeed` × [`TURN_RATE`] radians a second while it moves. It is
/// kept upright and steady: knocks off walls don't set it spinning.
/// `root_of` gives the part physics moves for a seat, if this computer does.
pub fn drive_vehicles(
    tree: &mut InstanceTree,
    physics: &mut Physics,
    dt: f32,
    root_of: &dyn Fn(InstanceId) -> Option<InstanceId>,
) {
    for seat in tree.descendants_of_class(tree.workspace(), ClassKind::VehicleSeat) {
        let Some(root) = root_of(seat) else { continue };
        // The float versions, so a stick pushed part way drives part way.
        let throttle =
            (tree.get_number(seat, Property::ThrottleFloat).unwrap_or(0.0) as f32).clamp(-1.0, 1.0);
        let steer = (tree.get_number(seat, Property::SteerFloat).unwrap_or(0.0) as f32).clamp(-1.0, 1.0);
        if tree.get_bool(root, Property::Anchored) != Some(false) || !physics.is_grounded(root) {
            continue;
        }
        physics.glide(root);
        let max_speed = tree.get_number(seat, Property::MaxSpeed).unwrap_or(25.0) as f32;
        let torque = tree.get_number(seat, Property::Torque).unwrap_or(10.0) as f32;
        let turn_speed = tree.get_number(seat, Property::TurnSpeed).unwrap_or(1.0) as f32;
        let f = forward(tree, seat);
        let v = physics.velocity(root);
        let along = v.dot(f);
        let side = Vec3::new(v.x, 0.0, v.z) - f * along;
        // Backing up goes at half speed, which is easier to steer.
        let target = throttle * max_speed * if throttle < 0.0 { 0.5 } else { 1.0 };
        let step = torque * 5.0 * dt;
        // It glides over the ground (see `Physics::glide`): the seat does
        // the speeding up, and slowing down when the throttle is let go.
        let along = if throttle == 0.0 {
            along * (1.0 - 1.5 * dt).max(0.0)
        } else if throttle * along < 0.0 {
            // Pressing against the way it rolls brakes, quickly.
            let brake = step * 3.0;
            if along.abs() <= brake { 0.0 } else { along - along.signum() * brake }
        } else {
            along + crate::clamp_lenient(target - along, -step, step)
        };
        let grip = (1.0 - 14.0 * dt).max(0.0);
        let new_v = f * along + side * grip + Vec3::new(0.0, v.y, 0.0);
        if new_v != v {
            physics.set_velocity(root, new_v);
        }
        // Turning is the seat's job too: a steady yaw while steering, and no
        // spin at all otherwise, so it never wobbles or tips over.
        let grip_turn = (along.abs() / FULL_TURN_SPEED).min(1.0) * along.signum();
        let yaw_rate = -steer * turn_speed * TURN_RATE * grip_turn;
        physics.drive_spin(root, Vec3::new(0.0, yaw_rate, 0.0));
    }
}

/// The seat among `touches` that the character's root just touched, if any.
pub fn touched_seat(
    tree: &InstanceTree,
    root: InstanceId,
    touches: &[(InstanceId, InstanceId)],
) -> Option<InstanceId> {
    touches.iter().find_map(|&(a, b)| {
        let other = if a == root {
            b
        } else if b == root {
            a
        } else {
            return None;
        };
        (usable(tree, other) && tree.get_ref(other, Property::Occupant).is_none()).then_some(other)
    })
}
