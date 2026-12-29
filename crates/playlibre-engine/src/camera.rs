//! The follow camera's feel: how far it sits, how it zooms, and keeping it
//! out of walls. Kept apart from the drawing code so it can be tested.

use playlibre_instance::{InstanceId, InstanceTree, Property, Vec3, geometry};

/// How far behind the character the follow camera starts (studs).
pub const START_DISTANCE: f32 = 12.5;
/// How far it looks down when it starts (radians).
pub const START_PITCH: f32 = -0.35;
/// How close and how far the follow camera can zoom (studs). At the
/// closest it is in the character's head.
pub const MIN_DISTANCE: f32 = 0.5;
pub const MAX_DISTANCE: f32 = 128.0;
/// At or below this, the camera is in first person.
pub const FIRST_PERSON: f32 = 1.0;
/// Radians the camera turns for each pixel the mouse moves, across and up.
pub const MOUSE_TURN: (f32, f32) = (0.008_726_646, 0.008_726_646 * 0.77);
/// How far up or down the camera tilts.
pub const MOST_PITCH: f32 = 1.396_263_4;
/// How high above the root part the camera looks at (studs): the head.
pub const FOCUS_HEIGHT: f32 = 2.55;
/// Within this distance of the head, the character starts to fade.
const FADE_FROM: f32 = 3.0;

/// How see-through the player's own character is with the camera
/// `distance` from the head: clear far out, gone in first person.
pub fn self_fade(distance: f32) -> f32 {
    let fade = ((FADE_FROM - distance) / (FADE_FROM - FIRST_PERSON)).clamp(0.0, 1.0);
    (fade * 10.0).round() / 10.0
}

/// The distance after zooming by `lines` mouse-wheel notches (in is
/// positive). Each notch moves a share of the way, so zooming feels the
/// same close up and far out; zooming in from close snaps to first person.
pub fn zoom(distance: f32, lines: f32) -> f32 {
    if lines == 0.0 {
        return distance;
    }
    let zoomed = distance * 0.8f32.powf(lines);
    if lines > 0.0 && zoomed < 2.0 {
        return MIN_DISTANCE;
    }
    if lines < 0.0 && distance <= FIRST_PERSON {
        return 2.0f32.max(zoomed);
    }
    zoomed.clamp(MIN_DISTANCE, MAX_DISTANCE)
}

pub fn pinch_lines(delta: f32) -> f32 {
    -(1.0 + delta).max(0.01).ln() / 0.8f32.ln()
}

/// Moves a distance towards the one wanted, smoothly but quickly.
pub fn ease(distance: f32, wanted: f32, dt: f32) -> f32 {
    if (wanted - distance).abs() < 0.01 {
        return wanted;
    }
    distance + (wanted - distance) * (1.0 - (-14.0 * dt).exp())
}

const RISE_RATE: f32 = 20.0;
const MOST_RISE: f32 = 3.0;

pub fn rise(rise: f32, was: Option<f32>, now: f32, speed: f32, dt: f32) -> f32 {
    let off = was.map_or(0.0, |was| now - was - speed * dt);
    let rise = if off.abs() <= MOST_RISE { rise - off } else { 0.0 };
    let rise = rise * (-RISE_RATE * dt).exp();
    if rise.abs() < 1e-3 { 0.0 } else { rise.clamp(-MOST_RISE, MOST_RISE) }
}

/// How long the way behind the character must stay clear before a camera
/// a wall pulled in eases back out (seconds).
pub const CLEAR_HOLD: f32 = 0.25;

/// How far from the head the camera is drawn this frame, and how long the
/// way has been clear, from where it was drawn (`shown`), how far it could
/// be (`free`, from [`unblocked`]) and how long the way had been clear.
/// Walls pull it in at once; it eases back out only once the way has
/// stayed clear a moment. Among machines and crates the way opens and
/// shuts every few frames as the character walks, and a camera that
/// followed each gap jumped in and out (into the blocks and back), so the
/// whole view flickered.
pub fn steady(shown: f32, free: f32, clear_for: f32, dt: f32) -> (f32, f32) {
    if free < shown - 0.01 {
        return (free, 0.0);
    }
    let clear_for = clear_for + dt;
    if clear_for < CLEAR_HOLD {
        return (shown, clear_for);
    }
    (ease(shown, free, dt), clear_for)
}

/// Half the width of the bundle of rays [`unblocked`] looks along, where
/// the camera sits (studs): wide enough that it can't slip through the gap
/// between two blocks side by side.
const PROBE: f32 = 0.4;

/// How far from `focus`, along the unit vector `back`, the camera can sit
/// without a wall between it and the character: `distance`, or closer if
/// something solid is in the way. The character's own model, see-through
/// parts and parts that don't collide never get in the way. It looks along
/// a narrow bundle of rays from the head to around where the camera sits
/// (the middle and four around it, as the corners of the picture), the
/// nearest hit counting.
pub fn unblocked(
    tree: &InstanceTree,
    focus: Vec3,
    back: Vec3,
    distance: f32,
    model: Option<InstanceId>,
    physics: Option<&crate::physics::Physics>,
) -> f32 {
    if distance <= FIRST_PERSON {
        return distance;
    }
    let keep = |part: InstanceId| {
        if model.is_some_and(|m| part == m || tree.is_descendant_of(part, m).unwrap_or(false)) {
            return false;
        }
        if Some(part) == tree.terrain() {
            return true;
        }
        tree.get_bool(part, Property::CanCollide) != Some(false)
            && tree.get_number(part, Property::Transparency).unwrap_or(0.0) < 0.95
    };
    // Across and up, square to the way back.
    let across = back.cross(Vec3::new(0.0, 1.0, 0.0)).normalize_or_zero();
    let across = if across.length() > 0.5 { across } else { Vec3::new(1.0, 0.0, 0.0) };
    let up = across.cross(back).normalize_or_zero();
    let end = back * distance;
    let mut nearest: Option<f32> = None;
    if let Some(physics) = physics {
        physics.look_again(tree);
    }
    for (a, u) in [(0.0, 0.0), (1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        let ray = end + across * (a * PROBE) + up * (u * PROBE);
        let hit = match physics {
            Some(physics) => physics.raycast(tree, focus, ray, keep),
            None => geometry::raycast(tree, focus, ray, keep),
        };
        let Some(hit) = hit else { continue };
        // How far back along `back` the hit is.
        let along = hit.distance / ray.length().max(1e-6) * distance;
        nearest = Some(nearest.map_or(along, |n: f32| n.min(along)));
    }
    match nearest {
        // Sit a little in front of the wall, so its face doesn't fill the view.
        Some(hit) => (hit - 0.4).max(FIRST_PERSON.min(distance)),
        None => distance,
    }
}

/// The camera yaw (radians, about the up axis) that looks the way a
/// character with this yaw (degrees, as in its Orientation) faces: from behind.
pub fn behind(character_yaw: f32) -> f32 {
    character_yaw.to_radians()
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::{ClassKind, PropertyValue};

    #[test]
    fn steps_up_are_eased_at_any_frame_rate() {
        for fps in [15.0f32, 30.0, 60.0, 144.0] {
            let dt = 1.0 / fps;
            let mut rise = super::rise(0.0, Some(0.0), 0.8, 0.0, dt);
            assert!(rise < -0.1 && rise > -0.8, "{fps}: {rise}");
            let mut t = dt;
            while t < 0.4 {
                rise = super::rise(rise, Some(0.8), 0.8, 0.0, dt);
                t += dt;
            }
            assert_eq!(rise, 0.0, "{fps}");
        }
        assert_eq!(super::rise(0.0, Some(0.0), 1.0, 30.0, 1.0 / 30.0), 0.0);
        assert_eq!(super::rise(-0.5, Some(0.0), 40.0, 0.0, 1.0 / 30.0), 0.0);
        assert_eq!(super::rise(0.0, None, 0.8, 0.0, 1.0 / 30.0), 0.0);
    }

    #[test]
    fn zoom_moves_a_share_and_snaps_into_first_person() {
        assert_eq!(zoom(10.0, 0.0), 10.0);
        assert!((zoom(10.0, 1.0) - 8.0).abs() < 1e-4);
        assert!((zoom(8.0, -1.0) - 10.0).abs() < 1e-4);
        assert_eq!(zoom(2.2, 1.0), MIN_DISTANCE);
        assert_eq!(zoom(MIN_DISTANCE, -1.0), 2.0);
        assert_eq!(zoom(120.0, -3.0), MAX_DISTANCE);
        assert!((zoom(10.0, pinch_lines(0.25)) - 8.0).abs() < 1e-4);
        assert!(pinch_lines(-0.2) < 0.0);
        let mut d = 4.0;
        for _ in 0..60 {
            d = ease(d, 10.0, 1.0 / 60.0);
        }
        assert!((d - 10.0).abs() < 0.01);
    }

    #[test]
    fn the_character_fades_in_close() {
        assert_eq!(self_fade(START_DISTANCE), 0.0);
        assert_eq!(self_fade(FADE_FROM), 0.0);
        assert_eq!(self_fade(2.0), 0.5);
        assert_eq!(self_fade(FIRST_PERSON), 1.0);
        assert_eq!(self_fade(MIN_DISTANCE), 1.0);
    }

    #[test]
    fn walls_pull_the_camera_in_but_the_character_does_not() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let wall = tree.create(ClassKind::Part, "Wall").unwrap();
        tree.set_parent(wall, Some(ws)).unwrap();
        tree.set(wall, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 6.0))).unwrap();
        tree.set(wall, Property::Size, PropertyValue::Vec3(Vec3::new(20.0, 20.0, 1.0))).unwrap();
        let back = Vec3::new(0.0, 0.0, 1.0);
        let d = unblocked(&tree, Vec3::ZERO, back, 12.0, None, None);
        assert!((d - 5.1).abs() < 0.01, "{d}");
        // Glass and ghosts don't count.
        tree.set(wall, Property::Transparency, PropertyValue::Number(1.0)).unwrap();
        assert_eq!(unblocked(&tree, Vec3::ZERO, back, 12.0, None, None), 12.0);
        tree.set(wall, Property::Transparency, PropertyValue::Number(0.0)).unwrap();
        tree.set(wall, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
        assert_eq!(unblocked(&tree, Vec3::ZERO, back, 12.0, None, None), 12.0);
        tree.set(wall, Property::CanCollide, PropertyValue::Bool(true)).unwrap();
        // Nor does the character's own body.
        let model = tree.create(ClassKind::Model, "Me").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        tree.set_parent(wall, Some(model)).unwrap();
        assert_eq!(unblocked(&tree, Vec3::ZERO, back, 12.0, Some(model), None), 12.0);
        // Nothing to do in first person.
        assert_eq!(unblocked(&tree, Vec3::ZERO, back, 0.5, None, None), 0.5);
    }

    #[test]
    fn the_camera_does_not_slip_through_a_gap_between_blocks() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        // Two blocks side by side behind the character, a hair apart.
        for x in [-1.0, 1.0] {
            let block = tree.create(ClassKind::Part, "Block").unwrap();
            tree.set_parent(block, Some(ws)).unwrap();
            tree.set(block, Property::Position, PropertyValue::Vec3(Vec3::new(x, 0.0, 4.0))).unwrap();
            tree.set(block, Property::Size, PropertyValue::Vec3(Vec3::new(1.9, 1.9, 1.9))).unwrap();
        }
        let back = Vec3::new(0.0, 0.0, 1.0);
        let d = unblocked(&tree, Vec3::ZERO, back, 12.0, None, None);
        assert!(d < 3.1, "slipped through to {d}");
    }

    #[test]
    fn the_camera_waits_for_the_way_to_stay_clear_before_easing_out() {
        let dt = 1.0 / 60.0;
        // A wall pulls it in at once.
        let (shown, clear) = steady(12.0, 2.0, 1.0, dt);
        assert_eq!((shown, clear), (2.0, 0.0));
        // The way opens for a frame or two between blocks: it stays put.
        let (shown, clear) = steady(shown, 12.0, clear, dt);
        let (shown, clear) = steady(shown, 12.0, clear, dt);
        assert_eq!(shown, 2.0);
        let (shown, mut clear) = steady(shown, 2.0, clear, dt);
        assert_eq!(shown, 2.0);
        // Clear for good: after a moment it eases back out.
        let mut d = shown;
        for _ in 0..60 {
            (d, clear) = steady(d, 12.0, clear, dt);
        }
        assert!(d > 10.0, "{d}");
        // Zooming out in the open isn't held back.
        let (out, _) = steady(12.0, 14.0, clear, dt);
        assert!(out > 12.0);
    }
}
