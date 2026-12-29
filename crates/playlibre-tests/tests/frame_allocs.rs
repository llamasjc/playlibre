//! Memory allocations a frame of the factory makes, drawn the way a phone
//! draws it.
//!
//! `cargo test -p playlibre-tests --test frame_allocs -- --ignored --nocapture`

use bevy::prelude::*;
use playlibre_engine::view::GraphicsQuality;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};
use playlibre_tests::view;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn phone_frame_allocations() {
    let (tree, riders) = view::factory();
    count(tree, riders);
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn scripted_phone_frame_allocations() {
    let (mut tree, _) = view::factory();
    let player = tree.service(ClassKind::StarterPlayer).unwrap();
    let script = tree.create(ClassKind::LocalScript, "Moves").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(MOVES_SCRIPT.into())).unwrap();
    let scripts = tree.find_first_child(player, "StarterPlayerScripts").unwrap().unwrap();
    tree.set_parent(script, Some(scripts)).unwrap();
    count(tree, view::Riders::default());
}

fn count(tree: InstanceTree, riders: view::Riders) {
    let mut app = view::app_with(tree, riders, UVec2::new(960, 540), 3, |app| {
        app.insert_resource(GraphicsQuality::new(false, 3).phone());
    });
    for _ in 0..300 {
        app.update();
    }
    let frames = 300;
    let region = Region::new(GLOBAL);
    for _ in 0..frames {
        app.update();
    }
    let change = region.change();
    let each = (change.allocations + change.reallocations) / frames;
    println!(
        "{each} allocations and {:.1} KiB a frame",
        change.bytes_allocated as f64 / frames as f64 / 1024.0
    );
}

const MOVES_SCRIPT: &str = r#"
local RunService = game:GetService("RunService")
local items = workspace:WaitForChild("Items"):GetChildren()
local posed, placed, bulk = {}, {}, {}
for i, item in items do
    item.CanCollide = false
    if i <= 600 then
        posed[i] = { part = item, home = item.CFrame }
    elseif i <= 1000 then
        placed[i - 600] = { part = item, home = item.Position }
    else
        bulk[i - 1000] = item
    end
end
local homes, goals = {}, {}
for i, item in bulk do
    homes[i] = item.CFrame
end
local machines = {}
for i = 0, 25 do
    local machine = workspace["Machine" .. i]
    machines[i + 1] = { model = machine, home = machine:GetPivot() }
end
local t = 0
RunService.RenderStepped:Connect(function(dt)
    t += dt
    local sway = math.sin(t * 3)
    for i, one in posed do
        one.part.CFrame = one.home * CFrame.new(sway, 0.2, 0) * CFrame.Angles(0, t + i, 0)
    end
    for _, one in placed do
        one.part.Position = one.home + Vector3.new(sway, 0, 0)
    end
    local turn = CFrame.Angles(0, sway, 0)
    for i, home in homes do
        goals[i] = home * turn
    end
    workspace:BulkMoveTo(bulk, goals, Enum.BulkMoveMode.FireCFrameChanged)
    for _, one in machines do
        one.model:PivotTo(one.home * CFrame.new(0, sway, 0))
    end
end)
"#;
