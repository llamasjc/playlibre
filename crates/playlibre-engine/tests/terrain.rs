//! Terrain: scripts build it, things land on it, characters climb it,
//! rays hit it, and joined computers get it.

use std::cell::RefCell;
use std::rc::Rc;

use playlibre_engine::session::start_on;
use playlibre_engine::{CharacterInput, LogLevel, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Material, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn script(tree: &mut InstanceTree, source: &str) {
    let id = tree.create(ClassKind::Script, "Build").unwrap();
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(id, Some(sss)).unwrap();
}

fn printed(session: &mut PlaySession) -> Vec<String> {
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != LogLevel::Error), "{log:?}");
    log.into_iter().map(|l| l.text).collect()
}

/// A grass field 80 studs across with its top at y = 0, and three 4-stud
/// steps of rock up towards +X, from x = 12 to 24.
const FIELD: &str = r#"
    local t = workspace.Terrain
    t:FillBlock(CFrame.new(0, -4, 0), Vector3.new(80, 8, 60), Enum.Material.Grass)
    for i = 1, 3 do
        t:FillBlock(CFrame.new(10 + i * 4, i * 2, 0), Vector3.new(4, i * 4, 8), Enum.Material.Rock)
    end
"#;

#[test]
fn parts_land_on_terrain_and_fall_into_holes_dug_in_it() {
    let mut tree = InstanceTree::new();
    script(&mut tree, FIELD);
    let ws = tree.workspace();
    let drop = |tree: &mut InstanceTree, name: &str, x: f32| -> InstanceId {
        let p = tree.create(ClassKind::Part, name).unwrap();
        tree.set(p, Property::Position, PropertyValue::Vec3(Vec3::new(x, 10.0, -20.0))).unwrap();
        tree.set(p, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 2.0, 2.0))).unwrap();
        tree.set_parent(p, Some(ws)).unwrap();
        p
    };
    let crate_ = drop(&mut tree, "Crate", -20.0);
    let ball = drop(&mut tree, "Ball", 20.0);
    let mut session = start_on(tree, false).unwrap();
    for _ in 0..90 {
        session.step(DT, CharacterInput::default());
    }
    let t = session.runtime().tree().clone();
    let y = |id| t.borrow().get_vec3(id, Property::Position).unwrap().y;
    assert!((y(crate_) - 1.0).abs() < 0.05, "rests on the grass: {}", y(crate_));
    assert!((y(ball) - 1.0).abs() < 0.05);
    // Dig a pit under the ball.
    session
        .runtime()
        .run("dig", "workspace.Terrain:FillBall(Vector3.new(20, 0, -20), 4, Enum.Material.Air)")
        .unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    assert!(y(ball) < -1.5, "fell in: {}", y(ball));
    assert!((y(crate_) - 1.0).abs() < 0.05);
    printed(&mut session);
}

#[test]
fn characters_walk_up_terrain_steps() {
    let mut tree = InstanceTree::new();
    script(&mut tree, FIELD);
    let mut session = start_on(tree, true).unwrap();
    let c = session.character().unwrap();
    let t = session.runtime().tree().clone();
    let at = || t.borrow().get_vec3(c.root, Property::Position).unwrap();
    // Stand at the bottom of the steps and walk up them.
    session.step(DT, CharacterInput::default());
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(4.0, 3.0, 0.0))).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    let ground = at().y;
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    let mut highest = ground;
    for _ in 0..120 {
        session.step(DT, walk);
        highest = highest.max(at().y);
    }
    let end = at();
    assert!(end.x > 26.0, "got over the steps: {end:?}");
    assert!(highest > ground + 10.0, "climbed twelve studs: {ground} -> {highest}");
    assert!((end.y - ground).abs() < 0.1, "and down the far side: {end:?}");
    printed(&mut session);
}

#[test]
fn rays_hit_terrain_and_say_what_it_is_made_of() {
    let mut tree = InstanceTree::new();
    script(
        &mut tree,
        &format!(
            "{FIELD}\n{}",
            r#"
            local hit = workspace:Raycast(Vector3.new(-5, 20, 3), Vector3.new(0, -50, 0))
            print(hit.Instance.Name, hit.Position.Y, hit.Material, hit.Normal.Y)
            local step = workspace:Raycast(Vector3.new(16, 20, 0), Vector3.new(0, -50, 0))
            print(step.Position.Y, step.Material)
            workspace.Terrain:Clear()
            print(workspace:Raycast(Vector3.new(-5, 20, 3), Vector3.new(0, -50, 0)))
            "#
        ),
    );
    let mut session = start_on(tree, false).unwrap();
    session.step(DT, CharacterInput::default());
    let out = printed(&mut session);
    assert_eq!(out, ["Terrain 0 Enum.Material.Grass 1", "8 Enum.Material.Rock", "nil"]);
}

#[test]
fn terrain_is_saved_with_the_game_and_reaches_joined_players() {
    let mut tree = InstanceTree::new();
    let terrain = tree.terrain_or_make().unwrap();
    let axes = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
    tree.edit_voxels(terrain, |v| {
        v.fill_block(Vec3::new(0.0, -2.0, 0.0), axes, Vec3::new(64.0, 4.0, 64.0), Some(Material::Sand))
    })
    .unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Ann")
            .unwrap();
    let has_sand = |s: &PlaySession, x: i32| {
        let tree = s.runtime().tree().borrow();
        tree.terrain().and_then(|t| tree.voxels(t).ok()?.get(x, -1, 0)) == Some(Material::Sand)
    };
    let mut ok = false;
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if has_sand(&guest, 7) && guest.character().is_some() {
            ok = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(ok, "the guest got the terrain");
    // Digging on the host reaches the guest too.
    host.runtime()
        .run(
            "dig",
            "workspace.Terrain:FillBlock(CFrame.new(30, -2, 2), Vector3.new(4, 4, 4), Enum.Material.Air)",
        )
        .unwrap();
    let mut dug = false;
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if !has_sand(&guest, 7) {
            dug = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(dug, "the guest saw the hole");
    assert!(has_sand(&guest, 0));
}

#[test]
fn things_float_and_characters_swim_in_water() {
    let mut tree = InstanceTree::new();
    // A rock basin with water 8 deep inside, its top at y = 12.
    script(
        &mut tree,
        r#"
        local t = workspace.Terrain
        t:FillBlock(CFrame.new(0, 6, 0), Vector3.new(48, 12, 48), Enum.Material.Rock)
        t:FillBlock(CFrame.new(0, 8, 0), Vector3.new(32, 8, 32), Enum.Material.Water)
        local hit = workspace:Raycast(Vector3.new(0, 30, 0), Vector3.new(0, -50, 0))
        print(hit.Material, hit.Position.Y)
        "#,
    );
    let ws = tree.workspace();
    let float = tree.create(ClassKind::Part, "Float").unwrap();
    tree.set(float, Property::Position, PropertyValue::Vec3(Vec3::new(8.0, 7.0, 8.0))).unwrap();
    tree.set(float, Property::Size, PropertyValue::Vec3(Vec3::new(1.0, 1.0, 1.0))).unwrap();
    tree.set_parent(float, Some(ws)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    // Rays go through water to the bottom.
    assert_eq!(printed(&mut session), ["Enum.Material.Rock 4"]);
    let c = session.character().unwrap();
    let t = session.runtime().tree().clone();
    let at = |id| t.borrow().get_vec3(id, Property::Position).unwrap();
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(-5.0, 8.0, 0.0))).unwrap();
    for _ in 0..240 {
        session.step(DT, CharacterInput::default());
    }
    // The block bobbed up to the top; the character drifted up and treads water.
    assert!((at(float).y - 12.0).abs() < 1.0, "floats: {:?}", at(float));
    let treading = at(c.root).y;
    assert!(treading > 9.5 && treading < 13.0, "{treading}");
    // Swimming along.
    let swim = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    for _ in 0..30 {
        session.step(DT, swim);
    }
    let x = at(c.root).x;
    assert!(x > 0.0 && x < 7.0, "swims slower than walking: {x}");
    // Jumping at the top leaps out of the water.
    let jump = CharacterInput { jump: true, ..Default::default() };
    let mut highest = 0.0f32;
    for _ in 0..30 {
        session.step(DT, jump);
        highest = highest.max(at(c.root).y);
    }
    assert!(highest > 14.0, "leapt out: {highest}");
    printed(&mut session);
}

#[test]
fn characters_swim_in_water_parts() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(100.0, 1.0, 100.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    let water = tree.create(ClassKind::Part, "Water").unwrap();
    tree.set(water, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 5.0, 0.0))).unwrap();
    tree.set(water, Property::Size, PropertyValue::Vec3(Vec3::new(40.0, 10.0, 40.0))).unwrap();
    tree.set(water, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(water, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
    tree.set(
        water,
        Property::Material,
        PropertyValue::Enum(playlibre_instance::EnumValue::Material(Material::Water)),
    )
    .unwrap();
    tree.set_parent(water, Some(ws)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let c = session.character().unwrap();
    let t = session.runtime().tree().clone();
    let at = |id| t.borrow().get_vec3(id, Property::Position).unwrap();
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 4.0, 0.0))).unwrap();
    for _ in 0..240 {
        session.step(DT, CharacterInput::default());
    }
    let treading = at(c.root).y;
    assert!(treading > 7.5 && treading < 11.0, "treads water at the top: {treading}");
}

#[test]
fn a_lake_ending_partway_up_a_cell_is_swum_in_below_the_ground() {
    let mut tree = InstanceTree::new();
    // Ground parts with their top at y = 0 either side of a lake whose
    // water reaches y = -0.8 (inside the cell from -4 to 0), under a solid
    // lake part players pass through.
    script(
        &mut tree,
        r#"
        local PS = game:GetService("PhysicsService")
        PS:RegisterCollisionGroup("Water")
        PS:RegisterCollisionGroup("Players")
        PS:CollisionGroupSetCollidable("Water", "Players", false)
        for _, x in ipairs({-60, 60}) do
            local p = Instance.new("Part")
            p.Anchored, p.Size, p.Position = true, Vector3.new(60, 1, 200), Vector3.new(x, -0.5, 0)
            p.Parent = workspace
        end
        local w = Instance.new("Part")
        w.Name, w.Anchored, w.Transparency = "Water", true, 1
        w.Size, w.Position, w.CollisionGroup = Vector3.new(60, 2.2, 200), Vector3.new(0, -0.8, 0), "Water"
        w.Parent = workspace
        local t = workspace.Terrain
        t:FillBlock(CFrame.new(0, -8.8, 0), Vector3.new(64, 16, 200), Enum.Material.Water)
        t:FillBlock(CFrame.new(0, -22, 0), Vector3.new(64, 4, 200), Enum.Material.Mud)
        local m, o = t:ReadVoxels(Region3.new(Vector3.new(0, -4, 0), Vector3.new(4, 0, 4)), 4)
        print(m[1][1][1], o[1][1][1])
        game:GetService("Players").PlayerAdded:Connect(function(pl)
            pl.CharacterAdded:Connect(function(c)
                for _, d in ipairs(c:GetDescendants()) do
                    if d:IsA("BasePart") then d.CollisionGroup = "Players" end
                end
            end)
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let log = printed(&mut session);
    assert_eq!(log[0], "Enum.Material.Water 0.8125", "filled 3.25 of the cell's 4 studs");
    let t = session.runtime().tree().clone();
    {
        let tree = t.borrow();
        let v = tree.voxels(tree.terrain().unwrap()).unwrap();
        assert!(v.water_at(Vec3::new(0.0, -1.0, 0.0)) && !v.water_at(Vec3::new(0.0, -0.5, 0.0)));
        let back = playlibre_instance::voxels::Voxels::decode(&v.encode());
        assert_eq!(back.water_level(0, -1, 0), 0.8125, "kept when sent");
    }
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    let c = session.character().unwrap();
    let at = |id| t.borrow().get_vec3(id, Property::Position).unwrap();
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 6.0, 0.0))).unwrap();
    for _ in 0..240 {
        session.step(DT, CharacterInput::default());
    }
    let treading = at(c.root).y;
    assert!(treading > -4.0 && treading < -1.0, "treads water under the ground's top: {treading}");
    let swim = CharacterInput { move_dir: Vec3::new(0.0, 0.0, 1.0), ..Default::default() };
    for _ in 0..60 {
        session.step(DT, swim);
    }
    assert!(at(c.root).z > 2.0 && at(c.root).y < -1.0, "swims along: {:?}", at(c.root));
    printed(&mut session);
}

#[test]
fn terrain_slopes_are_walked_smoothly_not_as_steps() {
    let mut tree = InstanceTree::new();
    script(&mut tree, FIELD);
    let mut session = start_on(tree, true).unwrap();
    let c = session.character().unwrap();
    let t = session.runtime().tree().clone();
    let at = || t.borrow().get_vec3(c.root, Property::Position).unwrap();
    session.step(DT, CharacterInput::default());
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(4.0, 3.0, 0.0))).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    let (mut last, mut biggest_rise, mut biggest_drop) = (at().y, 0.0f32, 0.0f32);
    let mut airborne = 0;
    for _ in 0..120 {
        session.step(DT, walk);
        let (x, y) = (at().x, at().y);
        biggest_rise = biggest_rise.max(y - last);
        // (Past the top step is a twelve-stud cliff, which is fallen down.)
        if x < 23.0 {
            biggest_drop = biggest_drop.max(last - y);
        }
        last = y;
        if !session.physics().is_grounded(c.root) {
            airborne += 1;
        }
    }
    // A step of a cell is a slope a cell long: at walking speed (16 studs a
    // second) that is about a quarter of a stud a frame, never a whole step.
    assert!(biggest_rise < 0.45, "went up in jumps: {biggest_rise}");
    assert!(biggest_drop < 0.1, "never dropped on the way up: {biggest_drop}");
    assert!(airborne <= 30, "kept its feet on the slope ({airborne} frames off it, the cliff included)");
    assert!(at().x > 26.0, "got over the steps: {:?}", at());
    // Back down them from the top: still on the slope all the way.
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(22.0, 15.0, 0.0))).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    let back = CharacterInput { move_dir: Vec3::new(-1.0, 0.0, 0.0), ..Default::default() };
    let (mut last, mut biggest_drop, mut airborne) = (at().y, 0.0f32, 0);
    for _ in 0..50 {
        session.step(DT, back);
        biggest_drop = biggest_drop.max(last - at().y);
        last = at().y;
        if !session.physics().is_grounded(c.root) {
            airborne += 1;
        }
    }
    assert!(at().x < 11.0, "walked down: {:?}", at());
    assert!(biggest_drop < 0.45, "came down in drops: {biggest_drop}");
    assert!(airborne <= 2, "kept its feet on the way down ({airborne} frames off it)");
    printed(&mut session);
}

#[test]
fn parts_float_by_how_heavy_they_are() {
    let mut tree = InstanceTree::new();
    // The same basin: rock, with water from y = 4 up to y = 12.
    script(
        &mut tree,
        r#"
        local t = workspace.Terrain
        t:FillBlock(CFrame.new(0, 6, 0), Vector3.new(48, 12, 48), Enum.Material.Rock)
        t:FillBlock(CFrame.new(0, 8, 0), Vector3.new(32, 8, 32), Enum.Material.Water)
        "#,
    );
    let ws = tree.workspace();
    let block = |tree: &mut InstanceTree, name: &str, x: f32, material: Material| {
        let p = tree.create(ClassKind::Part, name).unwrap();
        tree.set(p, Property::Position, PropertyValue::Vec3(Vec3::new(x, 8.0, 8.0))).unwrap();
        tree.set(p, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 2.0, 2.0))).unwrap();
        tree.set(
            p,
            Property::Material,
            PropertyValue::Enum(playlibre_instance::EnumValue::Material(material)),
        )
        .unwrap();
        tree.set_parent(p, Some(ws)).unwrap();
        p
    };
    let wood = block(&mut tree, "Wood", -6.0, Material::Wood);
    let plastic = block(&mut tree, "Plastic", 0.0, Material::Plastic);
    let metal = block(&mut tree, "Metal", 6.0, Material::Metal);
    let mut session = start_on(tree, false).unwrap();
    for _ in 0..600 {
        session.step(DT, CharacterInput::default());
    }
    let t = session.runtime().tree().clone();
    let y = |id| t.borrow().get_vec3(id, Property::Position).unwrap().y;
    let surface = 12.0;
    // Plastic (seven tenths as heavy as water) floats with about seven
    // tenths of its two studs under; wood, lighter, rides higher.
    let plastic_under = surface - (y(plastic) - 1.0);
    assert!((plastic_under - 1.4).abs() < 0.35, "plastic {} under", plastic_under);
    let wood_under = surface - (y(wood) - 1.0);
    assert!(wood_under < plastic_under, "wood {wood_under} under, plastic {plastic_under}");
    // Metal sinks to the bottom.
    assert!(y(metal) < 5.5, "metal sank: {}", y(metal));
    printed(&mut session);
}

#[test]
fn swimmers_dive_where_they_look() {
    let mut tree = InstanceTree::new();
    script(
        &mut tree,
        r#"
        local t = workspace.Terrain
        t:FillBlock(CFrame.new(0, 4, 0), Vector3.new(40, 10, 40), Enum.Material.Rock)
        t:FillBlock(CFrame.new(0, 5, 0), Vector3.new(30, 8, 30), Enum.Material.Water)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let c = session.character().unwrap();
    let t = session.runtime().tree().clone();
    let at = || t.borrow().get_vec3(c.root, Property::Position).unwrap();
    session.step(DT, CharacterInput::default());
    t.borrow_mut().set(c.root, Property::Position, PropertyValue::Vec3(Vec3::new(-8.0, 6.0, 0.0))).unwrap();
    for _ in 0..180 {
        session.step(DT, CharacterInput::default());
    }
    let top = at().y;
    // Forward, looking down: down and along.
    let dive = CharacterInput { move_dir: Vec3::new(1.0, -0.7, 0.0), ..Default::default() };
    for _ in 0..20 {
        session.step(DT, dive);
    }
    let low = at();
    assert!(low.y < top - 2.0, "dived: {top} -> {low:?}");
    assert!(low.x > -8.0, "and went forward: {low:?}");
    // Forward, looking up: back up.
    let rise = CharacterInput { move_dir: Vec3::new(1.0, 0.7, 0.0), ..Default::default() };
    for _ in 0..20 {
        session.step(DT, rise);
    }
    assert!(at().y > low.y + 2.0, "came up: {:?}", at());
    printed(&mut session);
}

#[test]
fn full_chunks_hold_parts_up_until_dug() {
    let mut tree = InstanceTree::new();
    let terrain = tree.terrain_or_make().unwrap();
    let column = |x, z| (0..16).map(move |y| ((x, y, z), Some(Material::Rock)));
    let cells = (-32..32).flat_map(|x| (-32..32).flat_map(move |z| column(x, z)));
    tree.edit_voxels(terrain, |v| v.set_cells(cells)).unwrap();
    let part = tree.create(ClassKind::Part, "Crate").unwrap();
    tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(4.0, 4.0, 4.0))).unwrap();
    tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(10.0, 72.0, 10.0))).unwrap();
    let ws = tree.workspace();
    tree.set_parent(part, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    let t = session.runtime().tree().clone();
    let y = || t.borrow().get_vec3(part, Property::Position).unwrap().y;
    for _ in 0..120 {
        session.step(DT, CharacterInput::default());
    }
    assert!((y() - 66.0).abs() < 0.05, "rests on the rock: {}", y());
    t.borrow_mut().edit_voxels(terrain, |v| v.fill_ball(Vec3::new(10.0, 64.0, 10.0), 24.0, None)).unwrap();
    for _ in 0..120 {
        session.step(DT, CharacterInput::default());
    }
    assert!((30.0..60.0).contains(&y()), "falls into the hole: {}", y());
}
