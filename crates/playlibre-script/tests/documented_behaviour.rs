//! Members behaving as the public API docs say: casts of whole shapes,
//! moved models, events for a changed CFrame, plain error messages,
//! corners and pictures, and what new instances start with.

use playlibre_instance::{ClassKind, Property, PropertyValue};
use playlibre_script::ScriptRuntime;

/// Runs `src` after a few helpers, then a few frames.
fn run(src: &str) -> ScriptRuntime {
    let rt = ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts");
    let helpers = "local function part(size, at, parent) \
        local p = Instance.new('Part') p.Size = size p.CFrame = at p.Anchored = true \
        p.Parent = parent or workspace return p end \
        local function near(a, b) assert(math.abs(a - b) < 0.01, a .. ' is not ' .. b) end ";
    if let Err(err) = rt.run("test", &format!("{helpers}{src}")) {
        panic!("script failed: {err}");
    }
    for _ in 0..4 {
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
        let changes = rt.tree().borrow_mut().drain_changes();
        let errors = rt.fire_changes(&changes);
        assert!(errors.is_empty(), "{errors:?}");
    }
    rt
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn whole_shapes_are_cast_exactly() {
    run(r#"
        local floor = part(Vector3.new(4, 4, 4), CFrame.new(0, 0, 0))
        local down = Vector3.new(0, -50, 0)
        local block = workspace:Blockcast(CFrame.new(0, 20, 0), Vector3.one, down)
        assert(block.Instance == floor)
        near(block.Distance, 17.5)
        assert(block.Normal:FuzzyEq(Vector3.yAxis, 0.01))
        near(workspace:Spherecast(Vector3.new(0, 20, 0), 1, down).Distance, 17)
        -- A ball beside the edge touches it only as far out as it is round.
        near(workspace:Spherecast(Vector3.new(2.6, 20, 0), 1, down).Distance, 17.2)
        assert(workspace:Spherecast(Vector3.new(3.1, 20, 0), 1, down) == nil)
        local thing = part(Vector3.one, CFrame.new(0, 20, 0))
        near(workspace:Shapecast(thing, down).Distance, 17.5)
        local params = RaycastParams.new()
        params.FilterDescendantsInstances = { floor, thing }
        assert(workspace:Blockcast(CFrame.new(0, 20, 0), Vector3.one, down, params) == nil)
        "#);
}

#[test]
fn a_moved_model_stands_on_what_is_there() {
    run(r#"
        part(Vector3.new(10, 10, 10), CFrame.new(0, 5, 0))
        local model = Instance.new("Model")
        model.PrimaryPart = part(Vector3.new(2, 2, 2), CFrame.new(100, 0, 0), model)
        model.Parent = workspace
        model:MoveTo(Vector3.new(0, 5, 0))
        near(model.PrimaryPart.Position.Y, 11)
        -- Its box is turned as its PrimaryPart is.
        local long = Instance.new("Model")
        local turn = CFrame.Angles(0, math.rad(45), 0)
        long.PrimaryPart = part(Vector3.new(2, 2, 8), turn, long)
        assert(long:GetExtentsSize():FuzzyEq(Vector3.new(2, 2, 8), 0.01), tostring(long:GetExtentsSize()))
        "#);
}

#[test]
fn a_changed_cframe_is_heard() {
    let rt = run(r#"
        local p = part(Vector3.one, CFrame.new())
        p:GetPropertyChangedSignal("CFrame"):Connect(function() print("moved") end)
        p.Changed:Connect(function(name) if name == "CFrame" then print("changed") end end)
        p.CFrame = CFrame.new(1, 2, 3)
        "#);
    let mut lines = printed(&rt);
    lines.sort();
    assert_eq!(lines, ["changed", "moved"]);
}

#[test]
fn errors_from_the_engine_are_plain_strings() {
    let rt = run(r#"
        local ok, message = pcall(function() return workspace.Nope end)
        assert(not ok and type(message) == "string")
        print(message)
        assert(typeof(Instance.new("BindableEvent").Event) == "RBXScriptSignal")
        "#);
    let lines = printed(&rt);
    assert!(lines[0].ends_with(r#"Nope is not a valid member of Workspace "Workspace""#), "{lines:?}");
    assert!(!lines[0].contains("runtime error") && !lines[0].contains("stack"), "{lines:?}");
}

#[test]
fn corners_can_have_radii_of_their_own() {
    let rt = run(r#"
        local c = Instance.new("UICorner", workspace)
        assert(c.TopLeftRadius == UDim.new(0, 8))
        c.CornerRadius = UDim.new(0, 12)
        c.BottomLeftRadius = UDim.new(0, 0)
        assert(c.TopLeftRadius == UDim.new(0, 12) and c.BottomLeftRadius == UDim.new(0, 0))
        c.CornerRadius = UDim.new(0.5, 0)
        assert(c.BottomLeftRadius == UDim.new(0.5, 0))
        c.TopRightRadius = UDim.new(0, 3)
        "#);
    let tree = rt.tree().borrow();
    let c = tree.descendants_of_class(tree.workspace(), ClassKind::UICorner)[0];
    let own = playlibre_script::names::CORNER_RADII.map(|n| tree.get_extra(c, n).unwrap());
    assert_eq!(own.map(|o| o.is_some()), [false, true, false, false]);
}

#[test]
fn new_instances_start_as_documented() {
    let rt = run(r#"
        local start = {
            { "TextLabel", "TextSize", 8 },
            { "TextBox", "Text", "TextBox" },
            { "TextBox", "PlaceholderText", "" },
            { "BillboardGui", "MaxDistance", math.huge },
            { "BillboardGui", "Size", UDim2.new() },
            { "BillboardGui", "StudsOffset", Vector3.zero },
            { "HingeConstraint", "MotorMaxTorque", 0 },
            { "VectorForce", "Force", Vector3.new(1000, 0, 0) },
            { "Beam", "Transparency", NumberSequence.new(0.5) },
            { "DragDetector", "Axis", Vector3.yAxis },
            { "HumanoidDescription", "HatAccessory", "" },
            { "HumanoidDescription", "Head", 0 },
            { "WedgePart", "Name", "Wedge" },
            { "IntValue", "Name", "Value" },
            { "BindableEvent", "Name", "Event" },
            { "Part", "Name", "Part" },
        }
        for _, s in start do
            local got = Instance.new(s[1])[s[2]]
            assert(got == s[3], `{s[1]}.{s[2]} starts as {got}`)
        end
        "#);
    drop(rt);
}

#[test]
fn pictures_can_be_sliced_and_tiled() {
    let rt = run(r#"
        local i = Instance.new("ImageLabel", workspace)
        i.ScaleType = Enum.ScaleType.Slice
        i.SliceCenter = Rect.new(8, 8, 24, 24)
        assert(i.ScaleType == Enum.ScaleType.Slice and i.SliceCenter.Max.X == 24)
        local b = Instance.new("ImageButton")
        b.PressedImageContent = Content.fromUri("rbxassetid://5")
        assert(b.PressedImage == "rbxassetid://5")
        "#);
    let tree = rt.tree().borrow();
    let i = tree.descendants_of_class(tree.workspace(), ClassKind::ImageLabel)[0];
    let slice = playlibre_instance::EnumValue::ScaleType(playlibre_instance::ScaleType::Slice);
    assert_eq!(tree.get(i, Property::ScaleType), Ok(PropertyValue::Enum(slice)));
}

#[test]
fn enum_defaults_are_enum_items() {
    run(r#"
        assert(Instance.new("UIPageLayout").EasingStyle == Enum.EasingStyle.Back)
        assert(Instance.new("TextChatCommand").MatchMode == Enum.TextChatCommandMatchMode.StartsWith)
        assert(Instance.new("Decal").ResampleMode == Enum.ResamplerMode.Default)
        assert(Instance.new("AlignOrientation").AlignType == Enum.AlignType.AllAxes)
    "#);
}

#[test]
fn more_instances_start_as_documented() {
    run(r#"
        assert(Instance.new("AlignPosition").MaxVelocity == math.huge)
        assert(Instance.new("UISizeConstraint").MaxSize == Vector2.new(math.huge, math.huge))
        assert(Instance.new("Motor6D").MaxVelocity == 0)
        assert(Instance.new("GetTextBoundsParams").Size == 20)
        assert(Instance.new("DataStoreGetOptions").UseCache == true)
        assert(typeof(Instance.new("RayValue").Value) == "Ray")
        assert(Instance.new("BubbleChatMessageProperties").TextSize == 16)
        Instance.new("UITableLayout").Padding = UDim2.fromOffset(4, 6)
    "#);
}

#[test]
fn content_properties_go_with_the_older_ones() {
    run(r#"
        for _, c in {
            { "Decal", "Texture", "TextureContent" }, { "Beam", "Texture", "TextureContent" },
            { "Sound", "SoundId", "AudioContent" }, { "Animation", "AnimationId", "AnimationContent" },
            { "ImageLabel", "Image", "ImageContent" }, { "MeshPart", "TextureID", "TextureContent" },
            { "Shirt", "ShirtTemplate", "ShirtTemplateContent" }, { "Tool", "TextureId", "TextureContent" },
        } do
            local i = Instance.new(c[1])
            assert(i[c[3]] == Content.none and i[c[3]].SourceType == Enum.ContentSourceType.None, c[1])
            i[c[3]] = Content.fromAssetId(9)
            assert(i[c[2]] == "rbxassetid://9", c[1])
            i[c[2]] = "rbxassetid://7"
            assert(i[c[3]].Uri == "rbxassetid://7", c[1])
        end
    "#);
}

#[test]
fn stats_and_configs_answer() {
    run(r#"
        part(Vector3.one, CFrame.new())
        local stats = game:GetService("Stats")
        assert(stats.InstanceCount > 5 and stats.PrimitivesCount == 1 and stats.MovingPrimitivesCount == 0)
        assert(stats.FrameTime > 0 and stats.HeartbeatTimeMs > 1)
        assert(stats.MemoryTrackingEnabled == false and stats:GetMemoryUsageMbFiltered("Gui") == 0)

        local configs = game:GetService("ConfigService")
        assert(configs:GetConfigAsync():GetValue("Speed") == nil)
        configs:SetTestingValue("Speed", 5)
        local config, fired = configs:GetConfigAsync(), 0
        config:GetValueChangedSignal("Speed"):Connect(function() fired += 1 end)
        assert(config:GetValue("Speed") == 5 and not config.Outdated)
        configs:ClearTestingValue("Speed")
        assert(config:GetValue("Speed") == 5 and config.Outdated)
        config:Refresh()
        assert(config:GetValue("Speed") == nil and not config.Outdated)
        task.wait()
        assert(fired == 1)
    "#);
}

#[test]
fn activated_says_what_pressed_the_button() {
    let rt = run(r#"
        local button = Instance.new("TextButton", Instance.new("ScreenGui", workspace))
        button.Activated:Connect(function(input, count)
            print(input.UserInputType.Name, count)
        end)
    "#);
    let button = {
        let tree = rt.tree().borrow();
        tree.descendants_of_class(tree.workspace(), ClassKind::TextButton)[0]
    };
    assert!(rt.click_button(button).is_empty());
    assert_eq!(printed(&rt), ["MouseButton1 0"]);
}
