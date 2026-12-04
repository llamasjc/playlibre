use playlibre_script::ScriptRuntime;

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts")
}

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

fn steps(rt: &ScriptRuntime, n: usize) {
    for _ in 0..n {
        let changes = rt.tree().borrow_mut().drain_changes();
        let mut errors = rt.fire_changes(&changes);
        errors.extend(rt.step(0.1));
        assert!(errors.is_empty(), "{errors:?}");
    }
}

const SETUP: &str = r##"
    local gui = Instance.new("ScreenGui")
    gui.Parent = workspace
    local sheet = Instance.new("StyleSheet")
    sheet.Parent = workspace
    local link = Instance.new("StyleLink")
    link.StyleSheet = sheet
    link.Parent = gui
    local panel = Instance.new("Frame")
    panel.Name = "Panel"
    panel.Parent = gui
    local button = Instance.new("TextButton")
    button.Name = "Ok"
    button.Parent = panel
    local label = Instance.new("TextLabel")
    label:AddTag("Title")
    label.Parent = panel
    _G.gui, _G.sheet, _G.panel, _G.button, _G.label = gui, sheet, panel, button, label
"##;

#[test]
fn rules_style_what_they_select() {
    let rt = runtime();
    run(&rt, SETUP);
    run(
        &rt,
        r##"
        local sheet = _G.sheet
        local frames = Instance.new("StyleRule")
        frames.Selector = "Frame"
        frames:SetProperties({ BackgroundColor3 = Color3.new(1, 0, 0), BorderSizePixel = 4 })
        frames.Parent = sheet
        local inner = Instance.new("StyleRule")
        inner.Selector = "> TextButton"
        inner:SetProperty("Size", UDim2.fromOffset(50, 20))
        inner.Parent = frames
        local title = Instance.new("StyleRule")
        title.Selector = "Frame >> .Title"
        title:SetProperty("TextColor3", "$Accent")
        title.Parent = sheet
        local named = Instance.new("StyleRule")
        named.Selector = "#Ok::UICorner"
        named:SetProperty("CornerRadius", UDim.new(0, 8))
        named.Parent = sheet
        sheet:SetAttribute("Accent", "$Blue")
        sheet:SetAttribute("Blue", Color3.new(0, 0, 1))
        print(frames:GetProperty("BorderSizePixel"), #sheet:GetStyleRules(), frames.SelectorError == "")
    "##,
    );
    steps(&rt, 2);
    run(
        &rt,
        r##"
        local p, b, l = _G.panel, _G.button, _G.label
        print(p.BackgroundColor3, p.BorderSizePixel, b.Size, l.TextColor3)
        local corner = b:FindFirstChildOfClass("UICorner")
        print(corner and corner.CornerRadius, p:GetStyled("BorderSizePixel"))
        print(#_G.gui:QueryDescendants("Frame > TextButton"), #_G.gui:QueryDescendants(".Title"))
    "##,
    );
    assert_eq!(printed(&rt), vec!["4 3 true", "1, 0, 0 4 {0, 50}, {0, 20} 0, 0, 1", "0, 8 4", "1 1",]);
}

#[test]
fn set_values_win_and_reset_brings_styles_back() {
    let rt = runtime();
    run(&rt, SETUP);
    run(
        &rt,
        r##"
        local rule = Instance.new("StyleRule")
        rule.Selector = "Frame"
        rule:SetProperty("BorderSizePixel", 6)
        rule.Parent = _G.sheet
        _G.rule = rule
    "##,
    );
    steps(&rt, 2);
    run(&rt, "_G.panel.BorderSizePixel = 2");
    steps(&rt, 4);
    run(&rt, "print(_G.panel.BorderSizePixel, _G.panel:IsPropertyModified('BorderSizePixel'))");
    run(&rt, "_G.panel:ResetPropertyToDefault('BorderSizePixel')");
    steps(&rt, 2);
    run(&rt, "print(_G.panel.BorderSizePixel) _G.rule.Parent = nil");
    steps(&rt, 2);
    run(&rt, "print(_G.panel.BorderSizePixel == Instance.new('Frame').BorderSizePixel)");
    assert_eq!(printed(&rt), vec!["2 true", "6", "true"]);
}

#[test]
fn derives_priorities_and_states() {
    let rt = runtime();
    run(&rt, SETUP);
    run(
        &rt,
        r##"
        local base = Instance.new("StyleSheet")
        base:SetAttribute("Size", 3)
        base.Parent = workspace
        local low = Instance.new("StyleRule")
        low.Selector = "TextButton"
        low:SetProperty("BorderSizePixel", "$Size")
        low.Parent = base
        _G.sheet:SetDerives({ base })
        print(#_G.sheet:GetDerives(), _G.sheet:GetDerives()[1] == base)
        local high = Instance.new("StyleRule")
        high.Selector = "TextButton:Hover"
        high.Priority = 1
        high:SetProperty("BorderSizePixel", 9)
        high.Parent = _G.sheet
    "##,
    );
    steps(&rt, 2);
    run(&rt, "print(_G.button.BorderSizePixel, _G.button.GuiState)");
    let button = {
        let tree = rt.tree().borrow();
        let gui = tree.descendants(tree.workspace()).unwrap();
        gui.into_iter().find(|id| tree.class(*id) == Ok(playlibre_instance::ClassKind::TextButton)).unwrap()
    };
    rt.mouse_over(button, true);
    steps(&rt, 1);
    run(&rt, "print(_G.button.BorderSizePixel, _G.button.GuiState)");
    rt.mouse_over(button, false);
    steps(&rt, 1);
    run(&rt, "print(_G.button.BorderSizePixel)");
    assert_eq!(printed(&rt), vec!["1 true", "3 Enum.GuiState.Idle", "9 Enum.GuiState.Hover", "3"]);
}

#[test]
fn queries_turn_rules_on() {
    let rt = runtime();
    run(&rt, SETUP);
    run(
        &rt,
        r##"
        local q = Instance.new("StyleQuery")
        q.Name = "Wide"
        q:SetCondition("MinSize", Vector2.new(100000, 0))
        q.Parent = _G.panel
        local rule = Instance.new("StyleRule")
        rule.Selector = "Frame@Wide"
        rule:SetProperty("BorderSizePixel", 5)
        rule.Parent = _G.sheet
        _G.q = q
        print(q.IsActive, q:GetCondition("MinSize"))
    "##,
    );
    steps(&rt, 2);
    run(&rt, "print(_G.panel.BorderSizePixel) _G.q:SetConditions({ MinSize = Vector2.new(0, 0) })");
    steps(&rt, 2);
    run(&rt, "print(_G.panel.BorderSizePixel, _G.q.IsActive)");
    assert_eq!(printed(&rt), vec!["false 100000, 0", "0", "5 true"]);
}

#[test]
fn bad_selectors_say_why() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local rule = Instance.new("StyleRule")
        rule.Selector = "Frame >"
        print(rule.SelectorError ~= "")
        rule.Selector = "Frame > .A, TextLabel#B:Hover"
        print(rule.SelectorError == "")
    "##,
    );
    assert_eq!(printed(&rt), vec!["true", "true"]);
}

#[test]
fn transitions_tween_changes() {
    let rt = runtime();
    run(&rt, SETUP);
    run(
        &rt,
        r##"
        local rule = Instance.new("StyleRule")
        rule.Selector = "Frame"
        rule:SetProperty("BackgroundTransparency", 0)
        rule:SetPropertyTransition("BackgroundTransparency", TweenInfo.new(1, Enum.EasingStyle.Linear))
        rule.Parent = _G.sheet
        _G.rule = rule
    "##,
    );
    steps(&rt, 2);
    run(&rt, "print(_G.panel.BackgroundTransparency) _G.rule:SetProperty('BackgroundTransparency', 1)");
    steps(&rt, 3);
    run(
        &rt,
        "local t = _G.panel.BackgroundTransparency print(t > 0 and t < 1, _G.panel:GetStyled('BackgroundTransparency'))",
    );
    steps(&rt, 12);
    run(&rt, "print(_G.panel.BackgroundTransparency, (next(_G.rule:GetPropertyTransitions())))");
    assert_eq!(printed(&rt), vec!["0", "true 1", "1 BackgroundTransparency"]);
}
