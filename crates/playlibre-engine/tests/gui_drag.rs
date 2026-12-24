//! Dragging GUI objects with UIDragDetectors and `Draggable`, and where
//! scripts are told the pointer is.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};
use playlibre_script::{GUI_INSET, MouseRay, UserInput};

/// A 400 by 200 panel at (100, 100) with a 50 by 50 knob at (20, 30) in it.
const SETUP: &str = r#"
    local gui = Instance.new("ScreenGui")
    gui.Parent = game.Players.LocalPlayer:WaitForChild("PlayerGui")
    local panel = Instance.new("Frame")
    panel.Name = "Panel"
    panel.Position = UDim2.fromOffset(100, 100)
    panel.Size = UDim2.fromOffset(400, 200)
    panel.Parent = gui
    local knob = Instance.new("Frame")
    knob.Name = "Knob"
    knob.Position = UDim2.fromOffset(20, 30)
    knob.Size = UDim2.fromOffset(50, 50)
    knob.Parent = panel
    local det = Instance.new("UIDragDetector")
    local function show(...)
        local out = {}
        for _, u in { ... } do
            table.insert(out, string.format("%.3g,%.3g %.3g,%.3g", u.X.Scale, u.X.Offset, u.Y.Scale, u.Y.Offset))
        end
        print(unpack(out))
    end
"#;

struct Rig {
    session: PlaySession,
    knob: InstanceId,
}

fn rig(source: &str) -> Rig {
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::LocalScript, "Test").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(format!("{SETUP}\n{source}"))).unwrap();
    let starter = tree.service(ClassKind::StarterPlayer).unwrap();
    let scripts = tree.find_first_child(starter, "StarterPlayerScripts").unwrap().unwrap_or(starter);
    tree.set_parent(script, Some(scripts)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    session.set_viewport(1000.0, 800.0);
    step(&mut session);
    step(&mut session);
    let knob = {
        let tree = session.runtime().tree().borrow();
        let all = tree.descendants(session.local_player().unwrap()).unwrap();
        all.into_iter().find(|id| tree.name(*id).ok() == Some("Knob")).expect("the script made its GUI")
    };
    Rig { session, knob }
}

fn step(session: &mut PlaySession) {
    session.step(1.0 / 60.0, CharacterInput::default());
}

impl Rig {
    /// Points at (x, y) where GUI objects are measured from.
    fn point(&mut self, x: f32, y: f32) {
        self.session.set_mouse(Some(MouseRay {
            origin: Vec3::ZERO,
            direction: Vec3::new(0.0, -1.0, 0.0),
            x,
            y: y + GUI_INSET,
        }));
    }

    /// Presses on the knob at (x, y) and moves to each of `to`.
    fn press(&mut self, x: f32, y: f32) {
        self.point(x, y);
        self.session.gui_hover(Some(self.knob));
        self.session.gui_input(UserInput::MouseButton1, true);
    }

    fn drag(&mut self, from: (f32, f32), to: &[(f32, f32)]) {
        self.press(from.0, from.1);
        for &(x, y) in to {
            self.point(x, y);
            step(&mut self.session);
        }
        self.session.gui_input(UserInput::MouseButton1, false);
        step(&mut self.session);
    }

    fn place(&self) -> [f32; 4] {
        let tree = self.session.runtime().tree().borrow();
        let Ok(PropertyValue::UDim2(u)) = tree.get(self.knob, Property::GuiPosition) else { panic!() };
        [u.x_scale, u.x_offset, u.y_scale, u.y_offset]
    }

    fn printed(&mut self) -> Vec<String> {
        let log = self.session.take_log();
        assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
        log.into_iter().map(|l| l.text).collect()
    }
}

fn near(a: [f32; 4], b: [f32; 4]) {
    assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01), "{a:?} isn't {b:?}");
}

#[test]
fn a_detector_makes_its_parent_follow_the_pointer() {
    let mut rig = rig(r#"
        det.DragStart:Connect(function(at) print("start", at) end)
        det.DragContinue:Connect(function(at) print("continue", at) show(knob.Position, det.DragUDim2) end)
        det.DragEnd:Connect(function(at) print("end", at) end)
        det:GetPropertyChangedSignal("DragUDim2"):Connect(function() print("moved") end)
        det.Parent = knob
    "#);
    rig.drag((130.0, 140.0), &[(140.0, 145.0), (330.0, 90.0)]);
    near(rig.place(), [0.0, 220.0, 0.0, -20.0]);
    let printed = rig.printed();
    assert_eq!(printed.iter().filter(|l| *l == "moved").count(), 2, "{printed:?}");
    let rest: Vec<_> = printed.iter().filter(|l| *l != "moved").collect();
    assert_eq!(
        rest,
        [
            "start 130, 140",
            "continue 140, 145",
            "0,30 0,35 0,10 0,5",
            "continue 330, 90",
            "0,220 0,-20 0,200 0,-50",
            "end 330, 90"
        ]
    );
    // The next drag starts from where this one ended.
    rig.drag((330.0, 90.0), &[(320.0, 90.0)]);
    near(rig.place(), [0.0, 210.0, 0.0, -20.0]);
}

#[test]
fn a_slider_moves_along_its_line_by_scale_within_its_track() {
    let mut rig = rig(r#"
        det.DragStyle = Enum.UIDragDetectorDragStyle.TranslateLine
        det.ResponseStyle = Enum.UIDragDetectorResponseStyle.Scale
        det.BoundingUI = panel
        det.Parent = knob
    "#);
    rig.drag((130.0, 140.0), &[(230.0, 300.0)]);
    near(rig.place(), [0.25, 20.0, 0.0, 30.0]);
    // Held inside: its right side stops at the panel's.
    rig.drag((230.0, 140.0), &[(900.0, 140.0)]);
    near(rig.place(), [330.0 / 400.0, 20.0, 0.0, 30.0]);
    rig.drag((450.0, 140.0), &[(-900.0, 140.0)]);
    near(rig.place(), [-20.0 / 400.0, 20.0, 0.0, 30.0]);
}

#[test]
fn turned_parents_turn_the_motion() {
    let mut rig = rig("panel.Rotation = 90 det.Parent = knob");
    // The panel's X axis points down the screen, its Y axis to the left.
    rig.drag((130.0, 140.0), &[(130.0, 150.0)]);
    near(rig.place(), [0.0, 30.0, 0.0, 30.0]);
    rig.drag((130.0, 140.0), &[(140.0, 140.0)]);
    near(rig.place(), [0.0, 30.0, 0.0, 20.0]);
}

#[test]
fn ui_scales_do_not_make_the_object_outrun_the_pointer() {
    let mut rig = rig(r#"
        local scale = Instance.new("UIScale")
        scale.Scale = 2
        scale.Parent = panel
        det.Parent = knob
    "#);
    rig.drag((160.0, 180.0), &[(180.0, 220.0)]);
    near(rig.place(), [0.0, 30.0, 0.0, 50.0]);
}

#[test]
fn limits_hold_and_can_be_measured_from_a_reference() {
    let mut rig = rig(r#"
        det.MinDragTranslation = UDim2.fromOffset(-10, 0)
        det.MaxDragTranslation = UDim2.fromOffset(40, 0)
        det.Parent = knob
        task.wait(0.5)
        det.ReferenceUIInstance = panel
        det.MinDragTranslation = UDim2.fromScale(-0.25, 0)
        det.MaxDragTranslation = UDim2.fromScale(0.25, 0)
        det.DragEnd:Connect(function() show(det.DragUDim2) end)
        print(det:GetReferencePosition())
    "#);
    rig.drag((130.0, 140.0), &[(330.0, 150.0)]);
    near(rig.place(), [0.0, 60.0, 0.0, 40.0]);
    for _ in 0..40 {
        step(&mut rig.session);
    }
    // Now its middle stays within a quarter of the panel's width from the panel's.
    rig.drag((170.0, 150.0), &[(900.0, 150.0)]);
    near(rig.place(), [0.0, 275.0, 0.0, 40.0]);
    assert_eq!(rig.printed(), ["{0, 100}, {0, 100}", "0,100 0,-35"]);
}

#[test]
fn rotating_turns_the_object_and_swings_it_round_a_reference() {
    let mut rig1 = rig(r#"
        det.DragStyle = Enum.UIDragDetectorDragStyle.Rotate
        det.DragContinue:Connect(function() print(math.round(knob.Rotation), math.round(det.DragRotation)) end)
        det.Parent = knob
    "#);
    // Its middle is at (145, 155): a quarter turn at a time, once round and on.
    let (x, y) = (145.0, 155.0);
    let turns = [(x, y + 20.0), (x - 20.0, y), (x, y - 20.0), (x + 20.0, y), (x, y + 20.0)];
    rig1.drag((x + 20.0, y), &turns);
    assert_eq!(rig1.printed(), ["90 90", "180 180", "270 270", "360 360", "450 450"]);
    near(rig1.place(), [0.0, 20.0, 0.0, 30.0]);

    let mut rig2 = rig(r#"
        det.DragStyle = Enum.UIDragDetectorDragStyle.Rotate
        det.ReferenceUIInstance = panel
        det.MinDragAngle = -10
        det.MaxDragAngle = 90
        det.DragEnd:Connect(function() print(math.round(knob.Rotation)) end)
        det.Parent = knob
    "#);
    // Round the panel's middle, (300, 200), and no further than a quarter turn.
    rig2.drag((145.0, 155.0), &[(345.0, 45.0), (400.0, 60.0)]);
    near(rig2.place(), [0.0, 345.0 - 100.0 - 25.0, 0.0, 45.0 - 100.0 - 25.0]);
    assert_eq!(rig2.printed(), ["90"]);
}

#[test]
fn script_functions_shape_the_motion() {
    let mut rig1 = rig(r#"
        det.DragRelativity = Enum.UIDragDetectorDragRelativity.Relative
        local order = {}
        det:AddConstraintFunction(2, function(u, r) table.insert(order, 2) return u, r end)
        local c = det:AddConstraintFunction(3, function() error("never") end)
        c:Disconnect()
        det:AddConstraintFunction(1, function(u, r)
            table.insert(order, 1)
            return UDim2.fromOffset(math.round(u.X.Offset / 50) * 50, math.round(u.Y.Offset / 50) * 50), r
        end)
        det.DragEnd:Connect(function() print(table.concat(order, " ")) end)
        det.Parent = knob
    "#);
    rig1.drag((130.0, 140.0), &[(200.0, 150.0)]);
    near(rig1.place(), [0.0, 70.0, 0.0, 30.0]);
    assert_eq!(rig1.printed(), ["1 2"]);

    // Its answers are final positions in the screen GUI, by an override too.
    let mut rig2 = rig(r#"
        det.DragStyle = Enum.UIDragDetectorDragStyle.Scriptable
        det.DragSpace = Enum.UIDragDetectorDragSpace.LayerCollector
        local calls = 0
        det:SetDragStyleFunction(function(at)
            calls += 1
            if calls == 1 then
                return UDim2.fromOffset(at.X, at.Y), 0
            elseif calls == 2 then
                return nil
            end
            return UDim2.fromOffset(5, 5), 15, Enum.UIDragDetectorDragRelativity.Relative, Enum.UIDragDetectorDragSpace.Parent
        end)
        det.DragEnd:Connect(function() print(knob.Rotation) end)
        det.Parent = knob
    "#);
    rig2.press(130.0, 140.0);
    rig2.point(200.0, 150.0);
    step(&mut rig2.session);
    near(rig2.place(), [0.0, 100.0, 0.0, 50.0]);
    rig2.point(210.0, 150.0);
    step(&mut rig2.session);
    near(rig2.place(), [0.0, 100.0, 0.0, 50.0]);
    rig2.point(211.0, 150.0);
    step(&mut rig2.session);
    rig2.session.gui_input(UserInput::MouseButton1, false);
    near(rig2.place(), [0.0, 25.0, 0.0, 35.0]);
    assert_eq!(rig2.printed(), ["15"]);
}

#[test]
fn custom_responses_disabled_detectors_and_setting_the_drag_by_hand() {
    let mut rig1 = rig(r#"
        det.ResponseStyle = Enum.UIDragDetectorResponseStyle.CustomScale
        det.DragEnd:Connect(function() show(det.DragUDim2) end)
        det.Parent = knob
    "#);
    rig1.drag((130.0, 140.0), &[(230.0, 160.0)]);
    near(rig1.place(), [0.0, 20.0, 0.0, 30.0]);
    assert_eq!(rig1.printed(), ["0.25,0 0.1,0"]);

    let mut rig2 = rig("det.Enabled = false det.Parent = knob");
    rig2.press(130.0, 140.0);
    assert!(!rig2.session.is_gui_dragging());

    let rig3 = rig(
        "det.Parent = knob det.DragUDim2 = UDim2.fromOffset(7, 8) det.DragRotation = 30 print(knob.Rotation)",
    );
    near(rig3.place(), [0.0, 27.0, 0.0, 38.0]);
}

#[test]
fn draggable_objects_drag_as_older_games_expect() {
    let mut rig = rig(r#"
        knob.Draggable = true
        knob.DragBegin:Connect(function(from) show(from) end)
        knob.DragStopped:Connect(function(x, y) print("stopped", x, y) end)
    "#);
    rig.drag((130.0, 140.0), &[(150.0, 150.0)]);
    near(rig.place(), [0.0, 40.0, 0.0, 40.0]);
    assert_eq!(rig.printed(), ["0,20 0,30", "stopped 150 150"]);
}

#[test]
fn a_drag_in_a_button_inside_belongs_to_the_button() {
    let mut rig = rig(r#"
        det.Parent = panel
        local button = Instance.new("TextButton")
        button.Parent = knob
        button.Name = "Button"
    "#);
    // On the knob, which takes no input itself, the panel is dragged.
    rig.press(130.0, 140.0);
    assert!(rig.session.is_gui_dragging());
    rig.session.gui_input(UserInput::MouseButton1, false);
    let button = {
        let tree = rig.session.runtime().tree().borrow();
        tree.find_first_child(rig.knob, "Button").unwrap()
    };
    rig.session.gui_hover(button);
    rig.session.gui_input(UserInput::MouseButton1, true);
    assert!(!rig.session.is_gui_dragging());
}

#[test]
fn pointers_are_told_where_gui_objects_are() {
    let mut rig = rig(r#"
        local mouse = game.Players.LocalPlayer:GetMouse()
        local uis = game:GetService("UserInputService")
        knob.InputBegan:Connect(function(input)
            print(input.Position, mouse.X, mouse.Y, uis:GetMouseLocation())
        end)
        knob.MouseEnter:Connect(function(x, y) print("enter", x, y) end)
        task.wait() -- (for the view's size)
        local camera = workspace.CurrentCamera
        local at = camera.CFrame * Vector3.new(1, 2, -10)
        local screen, view = camera:WorldToScreenPoint(at), camera:WorldToViewportPoint(at)
        print(screen.X == view.X, math.round(view.Y - screen.Y))
        local ray = camera:ScreenPointToRay(screen.X, screen.Y)
        print(ray.Direction:Dot((at - camera.CFrame.Position).Unit) > 0.9999)
    "#);
    rig.press(130.0, 140.0);
    assert_eq!(rig.printed(), ["true 58", "true", "enter 130 198", "130, 140, 0 130 140 130, 198"]);
}
