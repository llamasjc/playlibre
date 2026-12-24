//! The game GUI pieces scripts set up: controller selection, canvas groups,
//! multi-line text boxes, flex layouts, shadows and mouse pointer pictures.

use playlibre_instance::{ClassKind, Property, PropertyValue, UDim, UDim2};
use playlibre_script::ScriptRuntime;

mod common;

use common::{printed, run, runtime};

/// A player with a screen GUI holding buttons at the given places
/// (x, y, width, height), each named by its letter, and a plain frame.
fn gui_with_buttons(rt: &ScriptRuntime, places: &[(&str, [f32; 4])]) -> Vec<playlibre_instance::InstanceId> {
    let mut rects = Vec::new();
    let mut ids = Vec::new();
    {
        let mut tree = rt.tree().borrow_mut();
        let players = tree.service(ClassKind::Players).unwrap();
        let player = tree.create(ClassKind::Player, "Sam").unwrap();
        tree.set_parent(player, Some(players)).unwrap();
        let gui = tree.create(ClassKind::PlayerGui, "PlayerGui").unwrap();
        tree.set_parent(gui, Some(player)).unwrap();
        let screen = tree.create(ClassKind::ScreenGui, "Hud").unwrap();
        tree.set_parent(screen, Some(gui)).unwrap();
        let frame = tree.create(ClassKind::Frame, "Back").unwrap();
        tree.set_parent(frame, Some(screen)).unwrap();
        rects.push((frame, [0.0, 0.0, 400.0, 400.0]));
        for (name, rect) in places {
            let button = tree.create(ClassKind::TextButton, *name).unwrap();
            tree.set_parent(button, Some(screen)).unwrap();
            rects.push((button, *rect));
            ids.push(button);
        }
    }
    rt.set_gui_rects(rects);
    ids
}

#[test]
fn a_controller_moves_round_the_gui() {
    let rt = runtime();
    let ids = gui_with_buttons(
        &rt,
        &[("A", [0.0, 0.0, 50.0, 50.0]), ("B", [200.0, 0.0, 50.0, 50.0]), ("C", [0.0, 100.0, 50.0, 50.0])],
    );
    run(
        &rt,
        r#"
        local gs = game:GetService("GuiService")
        local hud = game:GetService("Players").LocalPlayer.PlayerGui.Hud
        for _, b in hud:GetChildren() do
            if b:IsA("TextButton") then
                b.SelectionGained:Connect(function() print("gained " .. b.Name) end)
                b.SelectionLost:Connect(function() print("lost " .. b.Name) end)
            end
        end
        gs:GetPropertyChangedSignal("SelectedObject"):Connect(function()
            print("now " .. (gs.SelectedObject and gs.SelectedObject.Name or "none"))
        end)
        print(hud.A.Selectable, hud.Back.Selectable)
        "#,
    );
    assert_eq!(printed(&rt), vec!["true false"]);
    assert_eq!(rt.gui_selected(), None);
    // The back button starts on the first one (top left).
    assert!(rt.gui_navigate("Toggle").is_empty());
    assert_eq!(rt.gui_selected(), Some(ids[0]));
    rt.gui_navigate("Right");
    assert_eq!(rt.gui_selected(), Some(ids[1]));
    rt.gui_navigate("Down");
    assert_eq!(rt.gui_selected(), Some(ids[2]));
    // Nothing further down: it stays.
    rt.gui_navigate("Down");
    assert_eq!(rt.gui_selected(), Some(ids[2]));
    rt.gui_navigate("Up");
    assert_eq!(rt.gui_selected(), Some(ids[0]));
    // A script's NextSelectionRight wins over what's nearest.
    run(&rt, "local hud = game.Players.LocalPlayer.PlayerGui.Hud hud.A.NextSelectionRight = hud.C");
    rt.gui_navigate("Right");
    assert_eq!(rt.gui_selected(), Some(ids[2]));
    rt.gui_navigate("Clear");
    assert_eq!(rt.gui_selected(), None);
    // GuiService:Select picks the first selectable one inside.
    run(&rt, "game:GetService('GuiService'):Select(game.Players.LocalPlayer.PlayerGui.Hud)");
    assert_eq!(rt.gui_selected(), Some(ids[0]));
    rt.step(0.05);
    assert_eq!(
        printed(&rt),
        vec![
            "gained A", "now A", "lost A", "gained B", "now B", "lost B", "gained C", "now C", "lost C",
            "gained A", "now A", "lost A", "gained C", "now C", "lost C", "now none", "gained A", "now A",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>()
    );
}

#[test]
fn hidden_objects_are_not_selected() {
    let rt = runtime();
    let ids = gui_with_buttons(&rt, &[("A", [0.0, 0.0, 50.0, 50.0]), ("B", [100.0, 0.0, 50.0, 50.0])]);
    run(&rt, "game.Players.LocalPlayer.PlayerGui.Hud.A.Visible = false");
    rt.gui_navigate("Toggle");
    assert_eq!(rt.gui_selected(), Some(ids[1]));
    // Turning navigation off stops the moves.
    run(&rt, "game:GetService('GuiService').GuiNavigationEnabled = false");
    rt.gui_navigate("Left");
    assert_eq!(rt.gui_selected(), Some(ids[1]));
}

#[test]
fn gui_group_and_text_box_settings_reach_the_drawing() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local g = Instance.new("CanvasGroup")
        g.Name = "Group"
        g.GroupTransparency = 0.25
        g.GroupColor3 = Color3.new(1, 0, 0)
        g.Parent = workspace
        local box = Instance.new("TextBox")
        box.Name = "Notes"
        box.MultiLine = true
        box.Parent = workspace
        print(g.ClassName, g.GroupTransparency, box.MultiLine)
        "#,
    );
    assert_eq!(printed(&rt), vec!["CanvasGroup 0.25 true"]);
    let tree = rt.tree().borrow();
    let group = tree.find_first_child(tree.workspace(), "Group").unwrap().unwrap();
    let notes = tree.find_first_child(tree.workspace(), "Notes").unwrap().unwrap();
    assert_eq!(tree.get_extra(group, "GroupTransparency").unwrap(), Some(PropertyValue::Number(0.25)));
    assert!(
        matches!(tree.get_extra(group, "GroupColor3").unwrap(), Some(PropertyValue::Color3(c)) if c.r == 1.0 && c.g == 0.0)
    );
    assert_eq!(tree.get_extra(notes, "MultiLine").unwrap(), Some(PropertyValue::Bool(true)));
}

fn find(rt: &ScriptRuntime, name: &str) -> playlibre_instance::InstanceId {
    let tree = rt.tree().borrow();
    tree.find_first_child(tree.workspace(), name).unwrap().unwrap()
}

#[test]
fn flex_settings_reach_the_drawing() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local list = Instance.new("UIListLayout")
        list.Name = "List"
        list.HorizontalFlex = Enum.UIFlexAlignment.SpaceBetween
        list.VerticalFlex = Enum.UIFlexAlignment.Fill
        list.ItemLineAlignment = Enum.ItemLineAlignment.Center
        list.Parent = workspace
        local item = Instance.new("UIFlexItem")
        item.Name = "Grow"
        item.FlexMode = Enum.UIFlexMode.Custom
        item.GrowRatio = 2
        item.ShrinkRatio = 0.5
        item.ItemLineAlignment = Enum.ItemLineAlignment.Stretch
        item.Parent = workspace
        print(list.HorizontalFlex, item.FlexMode, item.GrowRatio, item.ClassName, item:IsA("UIComponent"))
        "#,
    );
    assert_eq!(
        printed(&rt),
        vec!["Enum.UIFlexAlignment.SpaceBetween Enum.UIFlexMode.Custom 2 UIFlexItem true"]
    );
    let (list, item) = (find(&rt, "List"), find(&rt, "Grow"));
    let tree = rt.tree().borrow();
    let n = |id, name: &str| tree.get_extra(id, name).unwrap();
    assert_eq!(n(list, "HorizontalFlex"), Some(PropertyValue::Number(3.0)));
    assert_eq!(n(list, "VerticalFlex"), Some(PropertyValue::Number(1.0)));
    assert_eq!(n(list, "ItemLineAlignment"), Some(PropertyValue::Number(2.0)));
    assert_eq!(tree.class(item).unwrap(), ClassKind::Other);
    assert_eq!(tree.get_str(item, Property::OtherClass), Some("UIFlexItem"));
    assert_eq!(n(item, "FlexMode"), Some(PropertyValue::Number(4.0)));
    assert_eq!(n(item, "GrowRatio"), Some(PropertyValue::Number(2.0)));
    assert_eq!(n(item, "ShrinkRatio"), Some(PropertyValue::Number(0.5)));
    assert_eq!(n(item, "ItemLineAlignment"), Some(PropertyValue::Number(4.0)));
}

#[test]
fn shadow_settings_reach_the_drawing() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local s = Instance.new("UIShadow")
        s.Name = "Shade"
        print(s.Enabled, s.ShowBehindParent, s.Inset, s.Mode, s.ZIndex)
        s.Offset = UDim2.new(0, 4, 0, 6)
        s.Spread = UDim2.new(0.1, 0, 0, 2)
        s.BlurRadius = UDim.new(0, 8)
        s.Color = Color3.new(0, 0, 1)
        s.Transparency = 0.5
        s.Mode = Enum.ApplyShadowMode.Text
        s.Parent = workspace
        "#,
    );
    assert_eq!(printed(&rt), vec!["true true false Enum.ApplyShadowMode.Shape -1"]);
    let shade = find(&rt, "Shade");
    let tree = rt.tree().borrow();
    let n = |name: &str| tree.get_extra(shade, name).unwrap();
    assert_eq!(n("Offset"), Some(PropertyValue::UDim2(UDim2::new(0.0, 4.0, 0.0, 6.0))));
    assert_eq!(n("Spread"), Some(PropertyValue::UDim2(UDim2::new(0.1, 0.0, 0.0, 2.0))));
    assert_eq!(n("BlurRadius"), Some(PropertyValue::UDim(UDim::new(0.0, 8.0))));
    assert_eq!(n("Transparency"), Some(PropertyValue::Number(0.5)));
    assert_eq!(n("Mode"), Some(PropertyValue::Number(1.0)));
}

#[test]
fn the_mouse_picture_comes_from_the_input_service_then_the_mouse() {
    let rt = runtime();
    gui_with_buttons(&rt, &[]);
    assert_eq!(rt.mouse_icon(), None);
    run(&rt, "game.Players.LocalPlayer:GetMouse().Icon = 'rbxassetid://11'");
    assert_eq!(rt.mouse_icon().as_deref(), Some("rbxassetid://11"));
    run(&rt, "game:GetService('UserInputService').MouseIcon = 'rbxassetid://22'");
    assert_eq!(rt.mouse_icon().as_deref(), Some("rbxassetid://22"));
    // Hidden pointer: no picture either.
    run(&rt, "game:GetService('UserInputService').MouseIconEnabled = false");
    assert_eq!(rt.mouse_icon(), None);
    run(
        &rt,
        "local uis = game:GetService('UserInputService') uis.MouseIconEnabled = true uis.MouseIcon = '' \
         game.Players.LocalPlayer:GetMouse().Icon = ''",
    );
    assert_eq!(rt.mouse_icon(), None);
}

#[test]
fn click_detector_cursors_are_kept() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local p = Instance.new("Part")
        p.Name = "Lever"
        local d = Instance.new("ClickDetector")
        d.CursorIcon = "rbxassetid://33"
        d.Parent = p
        p.Parent = workspace
        "#,
    );
    let lever = find(&rt, "Lever");
    let tree = rt.tree().borrow();
    let d = tree.find_first_child_of_class(lever, ClassKind::ClickDetector).unwrap().unwrap();
    assert_eq!(
        tree.get_extra(d, "CursorIcon").unwrap(),
        Some(PropertyValue::String("rbxassetid://33".into()))
    );
}

#[test]
fn fonts_and_slices_scripts_set_reach_the_screen() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local label = Instance.new("TextLabel")
        label.Name = "L"
        label.Parent = workspace
        label.Font = Enum.Font.GothamBold
        local image = Instance.new("ImageLabel")
        image.Name = "I"
        image.Parent = workspace
        image.ScaleType = Enum.ScaleType.Slice
        image.SliceCenter = Rect.new(4, 4, 12, 12)
        print(image.ScaleType, image.SliceCenter.Max.X)
        label.FontFace = Font.new("rbxasset://fonts/families/RobotoMono.json", Enum.FontWeight.Light, Enum.FontStyle.Italic)
        "#,
    );
    assert_eq!(printed(&rt), vec!["Enum.ScaleType.Slice 12"]);
    let tree = rt.tree().borrow();
    let ws = tree.service(ClassKind::Workspace).unwrap();
    let label = tree.find_first_child(ws, "L").unwrap().unwrap();
    let image = tree.find_first_child(ws, "I").unwrap().unwrap();
    assert_eq!(
        tree.get_extra(label, "playlibre.face").unwrap(),
        Some(PropertyValue::String("Light Italic rbxasset://fonts/families/RobotoMono.json".into()))
    );
    assert!(matches!(tree.get_extra(image, "SliceCenter").unwrap(), Some(PropertyValue::String(_))));
}

#[test]
fn layouts_tell_how_much_room_they_take() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local gui = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer and nil or workspace)
        local box = Instance.new("Frame", gui)
        box.Size = UDim2.fromOffset(300, 200)
        local list = Instance.new("UIListLayout", box)
        list.FillDirection = Enum.FillDirection.Horizontal
        list.Padding = UDim.new(0, 10)
        for i = 1, 5 do
            local f = Instance.new("Frame", box)
            f.Name = "F" .. i
            f.Size = UDim2.fromOffset(90, 10 * i)
        end
        print(list.AbsoluteContentSize)
        list.Wraps = true
        print(list.AbsoluteContentSize)
        list.Parent = nil
        local grid = Instance.new("UIGridLayout", box)
        grid.CellSize = UDim2.new(0.25, 0, 0, 40)
        grid.CellPadding = UDim2.new()
        print(grid.AbsoluteContentSize, grid.AbsoluteCellCount, grid.AbsoluteCellSize)
        grid.FillDirectionMaxCells = 2
        print(grid.AbsoluteContentSize, grid.AbsoluteCellCount)

        local scroll = Instance.new("ScrollingFrame", gui)
        scroll.Size = UDim2.fromOffset(200, 100)
        scroll.CanvasSize = UDim2.fromOffset(0, 400)
        scroll.ScrollBarThickness = 8
        print(scroll.AbsoluteCanvasSize, scroll.AbsoluteWindowSize)

        local stroke = Instance.new("UIStroke", box)
        stroke.BorderOffset = UDim.new(0, 4)
        stroke.StrokeSizingMode = Enum.StrokeSizingMode.ScaledSize
        stroke.LineJoinMode = Enum.LineJoinMode.Miter
        stroke.ZIndex = 3
        local tab = Instance.new("UITableLayout", scroll)
        tab.Padding = UDim2.fromOffset(4, 5)
        tab.FillEmptySpaceColumns = true
        tab.MajorAxis = Enum.TableMajorAxis.ColumnMajor
        "#,
    );
    assert_eq!(
        printed(&rt),
        vec!["490, 50", "290, 90", "300, 80 4, 2 75, 40", "150, 120 2, 3", "200, 400 192, 100"]
    );
    let tree = rt.tree().borrow();
    let find = |class: ClassKind| {
        tree.descendants(tree.root()).unwrap().into_iter().find(|d| tree.class(*d) == Ok(class)).unwrap()
    };
    let has = |id, name: &str, v: PropertyValue| {
        assert_eq!(tree.get_extra(id, name).unwrap(), Some(v), "{name}");
    };
    let stroke = find(ClassKind::UIStroke);
    has(stroke, "BorderOffset", PropertyValue::UDim(UDim::new(0.0, 4.0)));
    has(stroke, "StrokeSizingMode", PropertyValue::Number(1.0));
    has(stroke, "LineJoinMode", PropertyValue::Number(2.0));
    has(stroke, "ZIndex", PropertyValue::Number(3.0));
    let table = find(ClassKind::UIListLayout);
    has(table, "ClassName", PropertyValue::String("UITableLayout".into()));
    has(table, "Padding", PropertyValue::UDim2(UDim2::new(0.0, 4.0, 0.0, 5.0)));
    has(table, "FillEmptySpaceColumns", PropertyValue::Bool(true));
    has(table, "MajorAxis", PropertyValue::Number(1.0));
}

#[test]
fn a_list_that_grows_says_so() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local gui = Instance.new("ScreenGui", workspace)
        local box = Instance.new("Frame", gui)
        box.Name = "Box"
        box.Size = UDim2.fromOffset(300, 200)
        local list = Instance.new("UIListLayout", box)
        local label = Instance.new("TextLabel", box)
        label.Name = "Label"
        label.Size = UDim2.fromOffset(100, 0)
        label.AutomaticSize = Enum.AutomaticSize.Y
        list:GetPropertyChangedSignal("AbsoluteContentSize"):Connect(function()
            print("list", list.AbsoluteContentSize)
        end)
        label:GetPropertyChangedSignal("TextBounds"):Connect(function() print("bounds") end)
        "#,
    );
    let label = {
        let tree = rt.tree().borrow();
        tree.descendants(tree.root()).unwrap().into_iter().find(|d| tree.name(*d) == Ok("Label")).unwrap()
    };
    rt.set_gui_rects(vec![(label, [0.0, 0.0, 100.0, 30.0])]);
    rt.set_gui_rects(vec![(label, [0.0, 0.0, 100.0, 30.0])]);
    assert_eq!(printed(&rt), vec!["list 100, 30"]);
    run(&rt, "workspace.ScreenGui.Box.Label.Text = 'much longer than it was'");
    rt.set_gui_rects(vec![(label, [0.0, 0.0, 100.0, 45.0])]);
    assert_eq!(printed(&rt), vec!["list 100, 45", "bounds"]);
}
