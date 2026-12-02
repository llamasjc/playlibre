use serde_json::{Value, json};

type Rgb = [u8; 3];
type V = [f32; 3];

const FLAT: V = [0.0, 0.0, 0.0];
const WHITE: Rgb = [240, 240, 240];
const BLACK: Rgb = [32, 32, 36];
const GOLD: Rgb = [230, 190, 60];
const STEEL: Rgb = [160, 165, 175];
const RED: Rgb = [200, 45, 45];
const NAVY: Rgb = [30, 40, 80];
const BROWN: Rgb = [120, 80, 45];
const JEANS: Rgb = [60, 85, 140];
const PINK: Rgb = [240, 160, 200];

fn part(size: V, at: V, turn: V, shape: &str, color: Rgb, neon: bool) -> Value {
    json!({ "size": size, "at": at, "turn": turn, "shape": shape, "color": color, "neon": neon })
}

fn b(size: V, at: V, color: Rgb) -> Value {
    part(size, at, FLAT, "Block", color, false)
}

fn t(size: V, at: V, turn: V, color: Rgb) -> Value {
    part(size, at, turn, "Block", color, false)
}

fn ball(size: V, at: V, color: Rgb) -> Value {
    part(size, at, FLAT, "Ball", color, false)
}

fn glow(size: V, at: V, color: Rgb) -> Value {
    part(size, at, FLAT, "Block", color, true)
}

fn glow_ball(size: V, at: V, color: Rgb) -> Value {
    part(size, at, FLAT, "Ball", color, true)
}

/// A round flat piece lying level, `d` across and `h` thick. (A ball
/// is as big as its smallest side, so it can't be flattened.)
fn disc(d: f32, h: f32, at: V, color: Rgb, neon: bool) -> Value {
    part([h, d, d], at, [0.0, 0.0, 90.0], "Cylinder", color, neon)
}

/// A round flat piece standing up and facing forward, like a badge.
fn badge(d: f32, h: f32, at: V, color: Rgb, neon: bool) -> Value {
    part([h, d, d], at, [0.0, 90.0, 0.0], "Cylinder", color, neon)
}

/// A five-pointed star standing up and facing forward, `r` from its
/// middle to its points: each point is two wedges back to back.
fn star(at: V, r: f32, thick: f32, color: Rgb) -> Vec<Value> {
    use playlibre_instance::{Rotation, Vec3};
    let middle = Vec3::new(at[0], at[1], at[2]);
    let inner = r * 0.4;
    let (long, wide) = (r - inner * 0.5, (inner * 0.62).max(0.05));
    let mut parts = vec![badge(inner * 2.2, thick, at, color, true)];
    for k in 0..5 {
        let a = (k as f32 * 72.0).to_radians();
        let up = Vec3::new(a.sin(), a.cos(), 0.0);
        let side = Vec3::new(a.cos(), -a.sin(), 0.0);
        for flip in [1.0f32, -1.0] {
            // The wedge's upright edge runs up the middle of the point.
            let edge = side * flip;
            let turn = Rotation { x: up.cross(edge), y: up, z: edge }.to_orientation();
            let pos = middle + up * (inner * 0.5 + long * 0.5) - edge * (wide * 0.5);
            parts.push(part(
                [thick, long, wide],
                [pos.x, pos.y, pos.z],
                [turn.x, turn.y, turn.z],
                "Wedge",
                color,
                true,
            ));
        }
    }
    parts
}

fn crown(band: Rgb, a: Rgb, c: Rgb) -> Vec<Value> {
    let mut parts = vec![glow([1.7, 0.25, 1.5], [0.0, 0.8, 0.0], band)];
    for (i, (x, z)) in [(-0.6, -0.55), (0.0, -0.6), (0.6, -0.55), (-0.6, 0.55), (0.0, 0.6), (0.6, 0.55)]
        .into_iter()
        .enumerate()
    {
        let h = if i % 2 == 0 { 0.6 } else { 0.8 };
        parts.push(glow([0.3, h, 0.3], [x, 0.9 + h * 0.5, z], if i % 2 == 0 { a } else { c }));
    }
    parts
}

fn pointy(color: Rgb, band: Rgb) -> Vec<Value> {
    vec![
        b([2.4, 0.1, 2.2], [0.0, 0.75, 0.0], color),
        b([1.54, 0.18, 1.44], [0.0, 0.88, 0.0], band),
        b([1.5, 0.5, 1.4], [0.0, 1.05, 0.0], color),
        b([1.1, 0.5, 1.0], [0.0, 1.55, 0.0], color),
        b([0.7, 0.5, 0.6], [0.0, 2.05, 0.0], color),
        t([0.35, 0.6, 0.35], [0.2, 2.45, 0.0], [0.0, 0.0, -20.0], color),
    ]
}

/// Shop items taken out of the catalog. Whoever has one keeps it.
pub(crate) const RETIRED: [&str; 1] = ["shop-mushroom-cap"];

fn hats() -> Vec<(&'static str, u32, Vec<Value>)> {
    vec![
        (
            "Party hat",
            250,
            vec![
                b([1.2, 0.4, 1.2], [0.0, 0.9, 0.0], [226, 86, 150]),
                b([0.8, 0.4, 0.8], [0.0, 1.3, 0.0], [250, 220, 70]),
                b([0.45, 0.4, 0.45], [0.0, 1.7, 0.0], [226, 86, 150]),
                ball([0.35, 0.35, 0.35], [0.0, 2.05, 0.0], WHITE),
            ],
        ),
        (
            "Headphones",
            400,
            vec![
                b([1.9, 0.2, 0.3], [0.0, 0.85, 0.0], [40, 40, 46]),
                b([0.2, 0.9, 0.3], [-0.9, 0.4, 0.0], [40, 40, 46]),
                b([0.2, 0.9, 0.3], [0.9, 0.4, 0.0], [40, 40, 46]),
                b([0.3, 0.6, 0.6], [-0.95, -0.1, 0.0], [70, 150, 230]),
                b([0.3, 0.6, 0.6], [0.95, -0.1, 0.0], [70, 150, 230]),
            ],
        ),
        (
            "Viking helmet",
            600,
            vec![
                b([1.75, 0.5, 1.55], [0.0, 0.95, 0.0], [150, 150, 160]),
                b([1.8, 0.15, 1.6], [0.0, 0.75, 0.0], [120, 80, 50]),
                t([0.25, 0.7, 0.25], [-1.0, 1.2, 0.0], [0.0, 0.0, 25.0], [240, 230, 200]),
                t([0.25, 0.7, 0.25], [1.0, 1.2, 0.0], [0.0, 0.0, -25.0], [240, 230, 200]),
            ],
        ),
        (
            "Credit Crown",
            crate::wallet::CREDIT_CROWN_PRICE,
            vec![
                b([1.7, 0.4, 1.5], [0.0, 0.9, 0.0], [250, 196, 40]),
                b([0.3, 0.5, 0.3], [-0.7, 1.3, -0.6], [250, 196, 40]),
                b([0.3, 0.5, 0.3], [0.7, 1.3, -0.6], [250, 196, 40]),
                b([0.3, 0.5, 0.3], [-0.7, 1.3, 0.6], [250, 196, 40]),
                b([0.3, 0.5, 0.3], [0.7, 1.3, 0.6], [250, 196, 40]),
                badge(0.75, 0.15, [0.0, 1.35, -0.8], [255, 222, 90], true),
                glow_ball([0.25, 0.25, 0.25], [0.0, 1.75, 0.0], [120, 220, 255]),
            ],
        ),
        ("Star crown", 1000, {
            // A gold band with a big glowing star standing at the front.
            let mut parts = vec![b([1.7, 0.35, 1.5], [0.0, 0.88, 0.0], [250, 200, 60])];
            parts.extend(star([0.0, 1.45, -0.62], 0.62, 0.16, [255, 230, 90]));
            parts
        }),
        (
            "Beanie",
            0,
            vec![
                b([1.7, 0.45, 1.5], [0.0, 0.88, 0.0], RED),
                b([1.76, 0.2, 1.56], [0.0, 0.68, 0.0], [160, 30, 35]),
                ball([0.4, 0.4, 0.4], [0.0, 1.2, 0.0], WHITE),
            ],
        ),
        ("Headband", 0, vec![b([1.66, 0.2, 1.46], [0.0, 0.45, 0.0], RED)]),
        (
            "Paper hat",
            0,
            vec![
                t([1.2, 0.1, 1.0], [-0.4, 1.0, 0.0], [0.0, 0.0, 40.0], WHITE),
                t([1.2, 0.1, 1.0], [0.4, 1.0, 0.0], [0.0, 0.0, -40.0], WHITE),
            ],
        ),
        (
            "Messy hair",
            0,
            vec![
                b([1.7, 0.3, 1.5], [0.0, 0.8, 0.0], BROWN),
                b([1.7, 0.9, 0.2], [0.0, 0.3, 0.76], BROWN),
                b([1.7, 0.2, 0.2], [0.0, 0.6, -0.72], BROWN),
                t([0.5, 0.3, 0.5], [-0.45, 1.0, -0.3], [0.0, 20.0, 15.0], BROWN),
                t([0.5, 0.3, 0.5], [0.4, 1.0, 0.2], [0.0, -25.0, -20.0], BROWN),
                t([0.45, 0.3, 0.45], [0.0, 1.05, 0.4], [10.0, 40.0, 0.0], BROWN),
            ],
        ),
        (
            "Baseball cap",
            50,
            vec![
                b([1.7, 0.4, 1.5], [0.0, 0.9, 0.0], [40, 90, 200]),
                b([1.4, 0.1, 0.7], [0.0, 0.72, -0.95], [40, 90, 200]),
                ball([0.2, 0.2, 0.2], [0.0, 1.12, 0.0], WHITE),
            ],
        ),
        (
            "Beret",
            50,
            vec![
                t([1.9, 0.25, 1.7], [-0.1, 0.85, 0.0], [0.0, 0.0, 8.0], [120, 30, 50]),
                b([0.1, 0.15, 0.1], [0.0, 1.05, 0.0], [120, 30, 50]),
            ],
        ),
        (
            "Nerd glasses",
            50,
            // One pair: two frames with their lenses, a bridge between
            // them, and hinges out to the arms along the sides of the head.
            vec![
                b([0.55, 0.42, 0.06], [-0.38, 0.1, -0.73], BLACK),
                b([0.55, 0.42, 0.06], [0.38, 0.1, -0.73], BLACK),
                b([0.4, 0.26, 0.06], [-0.38, 0.1, -0.75], [200, 230, 255]),
                b([0.4, 0.26, 0.06], [0.38, 0.1, -0.75], [200, 230, 255]),
                b([0.24, 0.1, 0.06], [0.0, 0.15, -0.73], BLACK),
                b([0.22, 0.1, 0.06], [-0.74, 0.15, -0.73], BLACK),
                b([0.22, 0.1, 0.06], [0.74, 0.15, -0.73], BLACK),
                b([0.06, 0.1, 1.26], [-0.81, 0.15, -0.13], BLACK),
                b([0.06, 0.1, 1.26], [0.81, 0.15, -0.13], BLACK),
            ],
        ),
        (
            "Bucket hat",
            75,
            vec![
                b([1.6, 0.45, 1.4], [0.0, 0.92, 0.0], [190, 170, 120]),
                b([2.2, 0.1, 2.0], [0.0, 0.72, 0.0], [170, 150, 100]),
            ],
        ),
        (
            "Traffic cone",
            75,
            vec![
                b([1.8, 0.15, 1.6], [0.0, 0.78, 0.0], [240, 110, 30]),
                b([1.2, 0.5, 1.1], [0.0, 1.1, 0.0], [240, 110, 30]),
                b([0.95, 0.25, 0.85], [0.0, 1.47, 0.0], WHITE),
                b([0.7, 0.5, 0.6], [0.0, 1.85, 0.0], [240, 110, 30]),
                b([0.4, 0.3, 0.35], [0.0, 2.25, 0.0], [240, 110, 30]),
            ],
        ),
        (
            "Fez",
            75,
            vec![
                b([1.1, 0.65, 1.0], [0.0, 1.02, 0.0], [170, 30, 40]),
                b([0.4, 0.06, 0.06], [0.22, 1.36, 0.0], BLACK),
                b([0.06, 0.45, 0.06], [0.45, 1.12, 0.0], BLACK),
            ],
        ),
        (
            "Hard hat",
            75,
            vec![
                b([1.7, 0.45, 1.5], [0.0, 0.92, 0.0], [245, 200, 40]),
                b([1.9, 0.08, 1.7], [0.0, 0.72, 0.0], [245, 200, 40]),
                b([0.25, 0.12, 1.5], [0.0, 1.18, 0.0], [225, 180, 30]),
            ],
        ),
        (
            "Sailor cap",
            75,
            vec![b([1.7, 0.4, 1.5], [0.0, 0.9, 0.0], WHITE), b([1.74, 0.12, 1.54], [0.0, 0.74, 0.0], NAVY)],
        ),
        (
            "Flower crown",
            75,
            vec![
                b([1.7, 0.12, 1.5], [0.0, 0.75, 0.0], [70, 150, 70]),
                ball([0.32, 0.32, 0.32], [-0.5, 0.82, -0.72], PINK),
                ball([0.32, 0.32, 0.32], [0.0, 0.82, -0.76], [250, 220, 70]),
                ball([0.32, 0.32, 0.32], [0.5, 0.82, -0.72], WHITE),
                ball([0.32, 0.32, 0.32], [-0.84, 0.82, 0.0], [170, 120, 230]),
                ball([0.32, 0.32, 0.32], [0.84, 0.82, 0.0], PINK),
                ball([0.32, 0.32, 0.32], [0.0, 0.82, 0.76], [250, 220, 70]),
            ],
        ),
        (
            "Sunglasses",
            75,
            vec![
                b([1.5, 0.3, 0.08], [0.0, 0.1, -0.74], BLACK),
                b([0.06, 0.1, 1.2], [-0.8, 0.15, -0.1], BLACK),
                b([0.06, 0.1, 1.2], [0.8, 0.15, -0.1], BLACK),
                b([0.25, 0.06, 0.05], [-0.4, 0.18, -0.8], WHITE),
            ],
        ),
        (
            "Ninja mask",
            75,
            vec![
                b([1.66, 0.35, 1.46], [0.0, 0.55, 0.0], BLACK),
                b([1.66, 0.55, 1.46], [0.0, -0.42, 0.0], BLACK),
                t([0.12, 0.12, 0.7], [-0.15, 0.5, 1.0], [-20.0, -15.0, 0.0], BLACK),
                t([0.12, 0.12, 0.7], [0.15, 0.5, 1.0], [-20.0, 15.0, 0.0], BLACK),
            ],
        ),
        (
            "Chef hat",
            100,
            vec![
                b([1.6, 0.5, 1.4], [0.0, 0.95, 0.0], WHITE),
                disc(2.0, 0.7, [0.0, 1.5, 0.0], WHITE, false),
                ball([1.3, 1.3, 1.3], [0.0, 1.75, 0.0], WHITE),
            ],
        ),
        (
            "Santa hat",
            100,
            vec![
                b([1.75, 0.3, 1.55], [0.0, 0.75, 0.0], WHITE),
                b([1.5, 0.45, 1.3], [0.0, 1.1, 0.0], RED),
                t([1.0, 0.45, 0.9], [0.15, 1.45, 0.1], [0.0, 0.0, -15.0], RED),
                t([0.6, 0.4, 0.55], [0.45, 1.7, 0.2], [0.0, 0.0, -35.0], RED),
                ball([0.4, 0.4, 0.4], [0.75, 1.8, 0.25], WHITE),
            ],
        ),
        (
            "Cat ears",
            100,
            vec![
                b([1.7, 0.12, 0.3], [0.0, 0.76, 0.0], BLACK),
                t([0.5, 0.5, 0.15], [-0.5, 0.95, 0.0], [0.0, 0.0, 45.0], BLACK),
                t([0.5, 0.5, 0.15], [0.5, 0.95, 0.0], [0.0, 0.0, 45.0], BLACK),
                t([0.28, 0.28, 0.05], [-0.5, 0.93, -0.09], [0.0, 0.0, 45.0], PINK),
                t([0.28, 0.28, 0.05], [0.5, 0.93, -0.09], [0.0, 0.0, 45.0], PINK),
            ],
        ),
        (
            "Spiky hair",
            100,
            vec![
                b([1.7, 0.3, 1.5], [0.0, 0.8, 0.0], [245, 210, 60]),
                b([1.7, 0.9, 0.2], [0.0, 0.3, 0.76], [245, 210, 60]),
                t([0.3, 0.7, 0.3], [-0.55, 1.15, 0.0], [0.0, 0.0, 30.0], [245, 210, 60]),
                t([0.3, 0.8, 0.3], [0.0, 1.2, -0.3], [-25.0, 0.0, 0.0], [245, 210, 60]),
                t([0.3, 0.7, 0.3], [0.55, 1.15, 0.0], [0.0, 0.0, -30.0], [245, 210, 60]),
                t([0.3, 0.7, 0.3], [0.0, 1.15, 0.4], [25.0, 0.0, 0.0], [245, 210, 60]),
            ],
        ),
        (
            "Top hat",
            125,
            vec![
                b([1.3, 1.2, 1.2], [0.0, 1.35, 0.0], BLACK),
                b([1.34, 0.2, 1.24], [0.0, 0.88, 0.0], [150, 30, 40]),
                b([2.0, 0.1, 1.8], [0.0, 0.75, 0.0], BLACK),
            ],
        ),
        (
            "Graduation cap",
            125,
            vec![
                b([1.6, 0.35, 1.4], [0.0, 0.88, 0.0], BLACK),
                t([1.9, 0.08, 1.9], [0.0, 1.1, 0.0], [0.0, 45.0, 0.0], BLACK),
                ball([0.15, 0.15, 0.15], [0.0, 1.17, 0.0], GOLD),
                b([0.08, 0.6, 0.08], [0.65, 0.85, -0.65], GOLD),
            ],
        ),
        (
            "Bunny ears",
            125,
            vec![
                b([1.7, 0.15, 0.3], [0.0, 0.8, 0.0], PINK),
                b([0.3, 1.1, 0.15], [-0.35, 1.35, 0.0], WHITE),
                b([0.3, 1.1, 0.15], [0.35, 1.35, 0.0], WHITE),
                b([0.15, 0.8, 0.05], [-0.35, 1.35, -0.09], PINK),
                b([0.15, 0.8, 0.05], [0.35, 1.35, -0.09], PINK),
            ],
        ),
        (
            "Police cap",
            125,
            vec![
                b([1.65, 0.25, 1.45], [0.0, 0.82, 0.0], BLACK),
                b([1.9, 0.3, 1.8], [0.0, 1.05, 0.0], NAVY),
                b([1.3, 0.08, 0.5], [0.0, 0.72, -0.9], BLACK),
                b([0.28, 0.22, 0.05], [0.0, 0.84, -0.75], GOLD),
            ],
        ),
        (
            "Mohawk",
            125,
            vec![
                b([0.3, 0.6, 1.4], [0.0, 0.95, 0.0], [60, 220, 90]),
                b([0.3, 0.4, 0.4], [0.0, 1.4, -0.4], [60, 220, 90]),
                b([0.3, 0.4, 0.4], [0.0, 1.4, 0.3], [60, 220, 90]),
            ],
        ),
        (
            "Shark fin",
            125,
            vec![
                b([0.15, 0.6, 0.9], [0.0, 0.95, 0.1], [110, 120, 135]),
                b([0.15, 0.45, 0.5], [0.0, 1.45, 0.3], [110, 120, 135]),
            ],
        ),
        (
            "Fedora",
            150,
            vec![
                b([2.2, 0.1, 2.0], [0.0, 0.75, 0.0], [90, 90, 95]),
                b([1.5, 0.55, 1.3], [0.0, 1.05, 0.0], [90, 90, 95]),
                b([1.54, 0.15, 1.34], [0.0, 0.88, 0.0], BLACK),
            ],
        ),
        (
            "Propeller cap",
            150,
            vec![
                b([0.85, 0.4, 0.75], [-0.42, 0.9, -0.37], RED),
                b([0.85, 0.4, 0.75], [0.42, 0.9, -0.37], [250, 210, 50]),
                b([0.85, 0.4, 0.75], [-0.42, 0.9, 0.37], [50, 110, 220]),
                b([0.85, 0.4, 0.75], [0.42, 0.9, 0.37], [60, 170, 80]),
                b([1.4, 0.1, 0.6], [0.0, 0.72, -0.95], RED),
                b([0.1, 0.4, 0.1], [0.0, 1.3, 0.0], [150, 150, 150]),
                t([1.6, 0.06, 0.25], [0.0, 1.5, 0.0], [0.0, 30.0, 0.0], [250, 210, 50]),
            ],
        ),
        (
            "Firefighter helmet",
            150,
            vec![
                b([1.7, 0.45, 1.5], [0.0, 0.92, 0.0], [190, 30, 30]),
                b([1.9, 0.08, 1.0], [0.0, 0.7, 0.5], [190, 30, 30]),
                b([0.2, 0.15, 1.5], [0.0, 1.2, 0.0], [160, 25, 25]),
                b([0.6, 0.55, 0.08], [0.0, 1.05, -0.8], GOLD),
            ],
        ),
        (
            "Antlers",
            150,
            vec![
                t([0.12, 0.7, 0.12], [-0.5, 1.0, 0.0], [0.0, 0.0, 25.0], BROWN),
                t([0.1, 0.35, 0.1], [-0.55, 1.35, 0.0], [0.0, 0.0, -25.0], BROWN),
                t([0.1, 0.4, 0.1], [-0.82, 1.32, 0.0], [0.0, 0.0, 50.0], BROWN),
                t([0.12, 0.7, 0.12], [0.5, 1.0, 0.0], [0.0, 0.0, -25.0], BROWN),
                t([0.1, 0.35, 0.1], [0.55, 1.35, 0.0], [0.0, 0.0, 25.0], BROWN),
                t([0.1, 0.4, 0.1], [0.82, 1.32, 0.0], [0.0, 0.0, -50.0], BROWN),
            ],
        ),
        (
            "Bird nest",
            150,
            vec![
                b([1.4, 0.3, 1.2], [0.0, 0.85, 0.0], [140, 100, 55]),
                ball([0.55, 0.5, 0.6], [0.0, 1.2, 0.0], [80, 150, 230]),
                b([0.12, 0.1, 0.2], [0.0, 1.25, -0.35], [245, 160, 40]),
            ],
        ),
        (
            "Devil horns",
            175,
            vec![
                t([0.22, 0.45, 0.22], [-0.5, 0.92, -0.2], [0.0, 0.0, 20.0], RED),
                t([0.14, 0.3, 0.14], [-0.6, 1.18, -0.2], [0.0, 0.0, 40.0], RED),
                t([0.22, 0.45, 0.22], [0.5, 0.92, -0.2], [0.0, 0.0, -20.0], RED),
                t([0.14, 0.3, 0.14], [0.6, 1.18, -0.2], [0.0, 0.0, -40.0], RED),
            ],
        ),
        (
            "Cowboy hat",
            175,
            vec![
                b([2.0, 0.1, 2.2], [0.0, 0.75, 0.0], [130, 85, 45]),
                t([0.6, 0.1, 2.2], [-1.25, 0.88, 0.0], [0.0, 0.0, -30.0], [130, 85, 45]),
                t([0.6, 0.1, 2.2], [1.25, 0.88, 0.0], [0.0, 0.0, 30.0], [130, 85, 45]),
                b([1.4, 0.6, 1.2], [0.0, 1.08, 0.0], [130, 85, 45]),
                b([1.44, 0.15, 1.24], [0.0, 0.86, 0.0], [60, 40, 25]),
            ],
        ),
        (
            "Robot visor",
            175,
            vec![
                b([1.66, 0.4, 1.46], [0.0, 0.15, 0.0], [140, 145, 155]),
                glow([1.3, 0.15, 0.05], [0.0, 0.15, -0.74], [255, 50, 50]),
            ],
        ),
        (
            "Pirate hat",
            200,
            vec![
                b([1.8, 0.5, 1.5], [0.0, 0.95, 0.0], BLACK),
                t([2.2, 0.6, 0.15], [0.0, 1.3, -0.75], [-15.0, 0.0, 0.0], BLACK),
                t([2.2, 0.6, 0.15], [0.0, 1.3, 0.75], [15.0, 0.0, 0.0], BLACK),
                b([2.2, 0.08, 0.2], [0.0, 1.6, -0.84], GOLD),
                badge(0.32, 0.1, [0.0, 1.3, -0.86], WHITE, false),
            ],
        ),
        (
            "Sombrero",
            200,
            vec![
                b([3.0, 0.1, 3.0], [0.0, 0.75, 0.0], [220, 190, 110]),
                b([1.3, 0.7, 1.3], [0.0, 1.15, 0.0], [220, 190, 110]),
                b([1.34, 0.15, 1.34], [0.0, 0.9, 0.0], RED),
            ],
        ),
        ("Witch hat", 225, pointy(BLACK, [60, 160, 80])),
        (
            "Pumpkin head",
            225,
            vec![
                b([1.9, 1.7, 1.7], [0.0, 0.0, 0.0], [240, 130, 30]),
                b([0.2, 1.72, 1.72], [-0.45, 0.0, 0.0], [215, 110, 25]),
                b([0.2, 1.72, 1.72], [0.45, 0.0, 0.0], [215, 110, 25]),
                b([0.2, 0.35, 0.2], [0.0, 1.0, 0.0], [70, 130, 50]),
                glow([0.3, 0.25, 0.05], [-0.4, 0.2, -0.86], [255, 220, 80]),
                glow([0.3, 0.25, 0.05], [0.4, 0.2, -0.86], [255, 220, 80]),
                glow([0.9, 0.15, 0.05], [0.0, -0.3, -0.86], [255, 220, 80]),
            ],
        ),
        (
            "Rainbow beanie",
            250,
            vec![
                b([1.76, 0.15, 1.56], [0.0, 0.66, 0.0], [230, 60, 60]),
                b([1.72, 0.15, 1.52], [0.0, 0.8, 0.0], [245, 150, 40]),
                b([1.62, 0.15, 1.42], [0.0, 0.94, 0.0], [245, 220, 60]),
                b([1.42, 0.15, 1.22], [0.0, 1.08, 0.0], [70, 180, 80]),
                b([1.1, 0.15, 0.9], [0.0, 1.22, 0.0], [60, 120, 230]),
                ball([0.4, 0.4, 0.4], [0.0, 1.38, 0.0], [150, 80, 210]),
            ],
        ),
        (
            "Space helmet",
            250,
            vec![
                b([1.9, 0.25, 1.7], [0.0, 0.85, 0.0], [235, 235, 240]),
                b([0.15, 1.6, 1.7], [-0.92, 0.05, 0.0], [235, 235, 240]),
                b([0.15, 1.6, 1.7], [0.92, 0.05, 0.0], [235, 235, 240]),
                b([1.9, 1.6, 0.15], [0.0, 0.05, 0.82], [235, 235, 240]),
                b([1.9, 0.3, 0.15], [0.0, -0.6, -0.82], [235, 235, 240]),
                b([1.7, 1.1, 0.1], [0.0, 0.15, -0.84], [50, 110, 170]),
                b([0.5, 0.15, 0.05], [-0.4, 0.45, -0.9], [180, 220, 250]),
                b([0.1, 0.6, 0.1], [0.7, 1.2, 0.5], [150, 150, 160]),
                glow_ball([0.22, 0.22, 0.22], [0.7, 1.55, 0.5], [255, 60, 60]),
            ],
        ),
        ("Wizard hat", 300, {
            let mut parts = pointy([90, 50, 160], [250, 210, 60]);
            parts.extend(star([0.0, 1.1, -0.74], 0.26, 0.06, [255, 230, 90]));
            parts.extend(star([0.3, 1.6, -0.54], 0.18, 0.06, [255, 230, 90]));
            parts
        }),
        (
            "Knight helmet",
            375,
            vec![
                b([1.8, 0.3, 1.6], [0.0, 0.85, 0.0], STEEL),
                b([0.15, 1.5, 1.6], [-0.88, 0.05, 0.0], STEEL),
                b([0.15, 1.5, 1.6], [0.88, 0.05, 0.0], STEEL),
                b([1.8, 1.5, 0.15], [0.0, 0.05, 0.78], STEEL),
                b([1.8, 0.45, 0.15], [0.0, 0.55, -0.78], STEEL),
                b([1.8, 0.15, 0.12], [0.0, 0.25, -0.79], [30, 30, 35]),
                b([1.8, 0.75, 0.15], [0.0, -0.3, -0.78], STEEL),
                b([0.2, 0.6, 1.2], [0.0, 1.3, 0.1], RED),
            ],
        ),
        (
            "Gold tiara",
            450,
            vec![
                b([1.66, 0.12, 1.46], [0.0, 0.8, 0.0], GOLD),
                t([0.35, 0.35, 0.06], [0.0, 0.95, -0.74], [0.0, 0.0, 45.0], GOLD),
                badge(0.2, 0.08, [0.0, 0.95, -0.78], [240, 90, 160], true),
            ],
        ),
        (
            "Samurai helmet",
            450,
            vec![
                b([1.8, 0.4, 1.6], [0.0, 0.9, 0.0], [120, 25, 30]),
                t([0.12, 0.8, 1.6], [-0.95, 0.45, 0.1], [0.0, 0.0, -15.0], [120, 25, 30]),
                t([0.12, 0.8, 1.6], [0.95, 0.45, 0.1], [0.0, 0.0, 15.0], [120, 25, 30]),
                b([1.8, 0.8, 0.12], [0.0, 0.45, 0.85], [120, 25, 30]),
                t([0.12, 0.7, 0.06], [-0.3, 1.3, -0.8], [0.0, 0.0, 30.0], GOLD),
                t([0.12, 0.7, 0.06], [0.3, 1.3, -0.8], [0.0, 0.0, -30.0], GOLD),
            ],
        ),
        (
            "Mini UFO",
            600,
            vec![
                // A saucer with a green dome, hovering just over the head
                // on a little beam.
                glow([0.25, 0.3, 0.25], [0.0, 0.85, 0.0], [120, 230, 140]),
                disc(2.0, 0.22, [0.0, 1.1, 0.0], [170, 175, 185], false),
                disc(1.3, 0.2, [0.0, 0.95, 0.0], [130, 135, 145], false),
                disc(1.2, 0.12, [0.0, 1.27, 0.0], [190, 195, 205], false),
                glow_ball([0.8, 0.8, 0.8], [0.0, 1.35, 0.0], [120, 230, 140]),
                glow_ball([0.16, 0.16, 0.16], [-0.85, 1.1, 0.0], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [0.85, 1.1, 0.0], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [0.0, 1.1, -0.85], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [0.0, 1.1, 0.85], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [-0.6, 1.1, -0.6], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [0.6, 1.1, 0.6], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [0.6, 1.1, -0.6], [255, 220, 70]),
                glow_ball([0.16, 0.16, 0.16], [-0.6, 1.1, 0.6], [255, 220, 70]),
            ],
        ),
        ("Fire crown", 750, crown([255, 140, 30], [255, 90, 20], [255, 200, 60])),
        ("Ice crown", 750, crown([120, 220, 255], WHITE, [80, 170, 255])),
    ]
}

fn clothes() -> Vec<(String, &'static str, u32, Rgb, bool)> {
    let mut list: Vec<_> = [
        ("Red tee", "shirt", 0, RED, false),
        ("Blue tee", "shirt", 0, [50, 100, 200], false),
        ("Green tee", "shirt", 0, [60, 160, 80], false),
        ("White tee", "shirt", 0, WHITE, false),
        ("Black tee", "shirt", 0, BLACK, false),
        ("Jeans", "pants", 0, JEANS, false),
        ("Black trousers", "pants", 0, BLACK, false),
        ("Khaki trousers", "pants", 0, [190, 170, 120], false),
        ("Gray sweatpants", "pants", 25, [130, 130, 135], false),
        ("Gray hoodie", "shirt", 75, [130, 130, 135], true),
        ("Denim jacket", "shirt", 100, [70, 100, 150], true),
        ("Leather jacket", "shirt", 150, BLACK, true),
        ("Astronaut shirt", "shirt", 125, [235, 235, 240], true),
        ("Astronaut trousers", "pants", 75, [235, 235, 240], false),
        ("Ninja shirt", "shirt", 75, BLACK, true),
        ("Ninja trousers", "pants", 50, BLACK, false),
        ("Firefighter coat", "shirt", 125, [180, 150, 90], true),
        ("Firefighter trousers", "pants", 75, [180, 150, 90], false),
        ("Chef jacket", "shirt", 75, WHITE, true),
        ("Chef trousers", "pants", 50, [60, 60, 60], false),
        ("Knight armor", "shirt", 200, STEEL, true),
        ("Knight leggings", "pants", 125, STEEL, false),
        ("Pirate shirt", "shirt", 100, [150, 30, 40], true),
        ("Pirate trousers", "pants", 50, BROWN, false),
        ("Wizard robe", "shirt", 150, [90, 50, 160], true),
        ("Wizard trousers", "pants", 75, [90, 50, 160], false),
        ("Builder vest", "shirt", 50, [245, 130, 30], false),
        ("Doctor scrubs", "shirt", 75, [60, 170, 170], false),
        ("Doctor trousers", "pants", 50, [60, 170, 170], false),
        ("Cowboy shirt", "shirt", 75, [150, 100, 60], true),
        ("Police shirt", "shirt", 100, NAVY, true),
        ("Police trousers", "pants", 50, NAVY, false),
        ("Sailor shirt", "shirt", 75, WHITE, false),
        ("Sailor trousers", "pants", 50, NAVY, false),
        ("Samurai robe", "shirt", 175, [120, 25, 30], true),
    ]
    .into_iter()
    .map(|(name, kind, price, color, sleeves)| (name.to_owned(), kind, price, color, sleeves))
    .collect();
    for (color, rgb) in [
        ("Red", [200, 40, 40]),
        ("Blue", [40, 70, 200]),
        ("Green", [40, 150, 60]),
        ("Yellow", [240, 210, 50]),
        ("Orange", [240, 130, 30]),
        ("Purple", [120, 60, 180]),
        ("Pink", [235, 110, 180]),
        ("Cyan", [60, 210, 220]),
    ] {
        list.push((format!("{color} space suit"), "shirt", 10, rgb, true));
        list.push((format!("{color} space suit trousers"), "pants", 5, rgb, false));
    }
    list
}

pub(crate) fn items() -> Vec<(String, String, &'static str, u32, Value)> {
    let id = |name: &str| format!("shop-{}", name.to_lowercase().replace(' ', "-"));
    let mut list: Vec<_> = hats()
        .into_iter()
        .map(|(name, price, parts)| {
            (id(name), name.to_owned(), "hat", price, json!({ "name": name, "parts": parts }))
        })
        .collect();
    for (name, kind, price, color, sleeves) in clothes() {
        let data = match kind {
            "shirt" => json!({ "name": name, "color": color, "sleeves": sleeves }),
            _ => json!({ "name": name, "color": color }),
        };
        list.push((id(&name), name, kind, price, data));
    }
    list
}

#[cfg(test)]
mod tests {
    #[test]
    fn items_fit_the_catalog() {
        let items = super::items();
        let mut ids: Vec<_> = items.iter().map(|i| i.0.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), items.len());
        for (_, name, kind, _, data) in &items {
            assert!(data.to_string().len() <= crate::MAX_ITEM, "{name}");
            match *kind {
                "hat" => assert!(playlibre_avatar::CustomHat::from_json(data).is_some(), "{name}"),
                _ => assert!(crate::is_clothing(data), "{name}"),
            }
        }
    }

    #[test]
    fn the_nerd_glasses_are_one_piece() {
        let data = super::items().into_iter().find(|i| i.1 == "Nerd glasses").unwrap().4;
        let boxes: Vec<([f64; 3], [f64; 3])> = data["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let v = |k: &str| [0, 1, 2].map(|i| p[k][i].as_f64().unwrap());
                (v("at"), v("size"))
            })
            .collect();
        // Boxes touch when they meet (or overlap) along every axis.
        let touch = |a: usize, b: usize| {
            (0..3).all(|i| {
                (boxes[a].0[i] - boxes[b].0[i]).abs() <= (boxes[a].1[i] + boxes[b].1[i]) * 0.5 + 1e-4
            })
        };
        let mut joined = vec![0];
        let mut k = 0;
        while k < joined.len() {
            for other in 0..boxes.len() {
                if !joined.contains(&other) && touch(joined[k], other) {
                    joined.push(other);
                }
            }
            k += 1;
        }
        assert_eq!(joined.len(), boxes.len(), "loose parts: {boxes:?}");
    }

    #[test]
    fn a_better_shop_hat_reaches_the_catalog_and_whoever_wears_it() {
        use rusqlite::params;
        let db = crate::open_db(None).unwrap();
        let new = super::items().into_iter().find(|i| i.0 == "shop-star-crown").unwrap().4;
        let old = serde_json::json!({ "name": "Star crown", "parts": [
            { "size": [1.7, 0.35, 1.5], "at": [0.0, 0.88, 0.0], "turn": [0.0, 0.0, 0.0], "shape": "Block",
              "color": [250, 200, 60], "neon": false },
            { "size": [0.5, 0.5, 0.5], "at": [0.0, 1.4, -0.5], "turn": [0.0, 0.0, 0.0], "shape": "Ball",
              "color": [250, 250, 140], "neon": true } ] });
        db.execute("UPDATE items SET data = ?1 WHERE item_id = 'shop-star-crown'", params![old.to_string()])
            .unwrap();
        // Worn from the app: the numbers went through f32 and back.
        let mut from_app = old.clone();
        from_app["parts"][0]["at"][1] = serde_json::json!(0.8799999952316284);
        let other = serde_json::json!({ "name": "Star crown", "parts": [old["parts"][0]] });
        for (id, name, item) in [("a", "Ann", &old), ("b", "Bob", &from_app), ("c", "Cat", &other)] {
            let look = serde_json::json!({ "skin": [1, 2, 3], "item": item });
            db.execute(
                "INSERT INTO accounts (player_id, name, about, look, signed_at, created) VALUES (?1, ?2, '', ?3, 0, 0)",
                params![id, name, look.to_string()],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO items (item_id, creator_id, name, kind, data, wears, created) VALUES ('shop-mushroom-cap', 'playlibre', 'Mushroom cap', 'hat', '{}', 0, 0)",
            [],
        )
        .unwrap();
        crate::wallet::create_tables(&db).unwrap();
        let data: String = db
            .query_row("SELECT data FROM items WHERE item_id = 'shop-star-crown'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&data).unwrap(), new);
        let look = |id: &str| -> serde_json::Value {
            let text: String = db
                .query_row("SELECT look FROM accounts WHERE player_id = ?1", params![id], |r| r.get(0))
                .unwrap();
            serde_json::from_str(&text).unwrap()
        };
        assert_eq!(look("a")["item"], new);
        assert_eq!(look("a")["skin"], serde_json::json!([1, 2, 3]));
        assert_eq!(look("b")["item"], new);
        // Someone else's hat that only shares the name is left alone.
        assert_eq!(look("c")["item"], other);
        let gone: i64 = db
            .query_row("SELECT COUNT(*) FROM items WHERE item_id = 'shop-mushroom-cap'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(gone, 0);
    }
}
