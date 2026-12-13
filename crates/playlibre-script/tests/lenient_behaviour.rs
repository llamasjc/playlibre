//! Members the lenient layer answers with real behaviour.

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
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn humanoid_states_change_and_fire() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local model = Instance.new("Model")
        local root = Instance.new("Part")
        root.Name = "HumanoidRootPart"
        root.Anchored = true
        root.Parent = model
        local h = Instance.new("Humanoid")
        h.Parent = model
        model.Parent = workspace
        _G.h = h
        h.StateChanged:Connect(function(old, new)
            print("changed", old.Name, new.Name)
        end)
        h.PlatformStanding:Connect(function(on)
            print("platform", on)
        end)
        h:ChangeState(Enum.HumanoidStateType.Physics)
        print(h:GetState().Name, h.PlatformStand)
        h:SetStateEnabled(Enum.HumanoidStateType.Jumping, false)
        h:ChangeState(Enum.HumanoidStateType.Jumping)
        print(h:GetState().Name, h:GetStateEnabled(Enum.HumanoidStateType.Jumping))
        h:ChangeState(Enum.HumanoidStateType.Running)
        print(h:GetState().Name, h.PlatformStand)
        print(h:GetLimb(Instance.new("Part")).Name)
        local arm = Instance.new("Part")
        arm.Name = "LeftUpperArm"
        print(h:GetLimb(arm).Name, h:GetBodyPartR15(arm).Name)
    "##,
    );
    let out = printed(&rt);
    assert_eq!(
        out,
        [
            "changed Running Physics",
            "Physics true",
            "Physics false",
            "changed Physics Running",
            "Running false",
            "Unknown",
            "LeftArm LeftUpperArm",
        ]
    );
}

#[test]
fn falling_down_gets_up_again() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local model = Instance.new("Model")
        local root = Instance.new("Part")
        root.Name = "HumanoidRootPart"
        root.Anchored = true
        root.Parent = model
        local h = Instance.new("Humanoid")
        h.Parent = model
        model.Parent = workspace
        _G.h = h
        h.StateChanged:Connect(function(_, new)
            print(new.Name)
        end)
        h:ChangeState(Enum.HumanoidStateType.FallingDown)
    "##,
    );
    steps(&rt, 60);
    run(&rt, "print(_G.h.PlatformStand)");
    assert_eq!(printed(&rt), ["FallingDown", "GettingUp", "Running", "false"]);
}

#[test]
fn rich_text_shows_without_its_tags() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local label = Instance.new("TextLabel")
        label.Text = "<b>Hi</b> &lt;3<br/>there"
        print(label.ContentText == label.Text)
        label.RichText = true
        print(label.ContentText)
        label.Text = ""
        print(label.TextBounds)
    "##,
    );
    assert_eq!(printed(&rt), ["true", "Hi <3\nthere", "0, 0"]);
}

#[test]
fn font_face_and_font_follow_each_other() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local label = Instance.new("TextLabel")
        label.Font = Enum.Font.GothamBold
        print(label.FontFace.Weight.Name, label.FontFace.Family)
        label.FontFace = Font.new("playlibre://fonts/Arial", Enum.FontWeight.Bold)
        print(label.Font.Name)
        print(Font.fromEnum(Enum.Font.SourceSansItalic).Style.Name)
    "##,
    );
    assert_eq!(printed(&rt), ["Bold playlibre://fonts/Gotham", "ArialBold", "Italic"]);
}

#[test]
fn touching_surfaces_make_joints() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local model = Instance.new("Model")
        local a = Instance.new("Part")
        a.Size = Vector3.new(4, 1, 4)
        a.Position = Vector3.new(0, 0.5, 0)
        a.TopSurface = Enum.SurfaceType.Studs
        a.Parent = model
        local b = Instance.new("Part")
        b.Size = Vector3.new(2, 1, 2)
        b.Position = Vector3.new(0, 1.5, 0)
        b.BottomSurface = Enum.SurfaceType.Inlet
        b.Parent = model
        local c = Instance.new("Part")
        c.Size = Vector3.new(2, 1, 2)
        c.Position = Vector3.new(10, 1.5, 0)
        c.BottomSurface = Enum.SurfaceType.Weld
        c.Parent = model
        model.Parent = workspace
        model:MakeJoints()
        print(#a:GetJoints(), #b:GetJoints(), #c:GetJoints())
        print(#a:GetConnectedParts(), a:GetJoints()[1].Name)
        model:MakeJoints()
        print(#a:GetJoints())
    "##,
    );
    assert_eq!(printed(&rt), ["1 1 0", "1 Snap", "1"]);
}

#[test]
fn localization_tables_translate() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local t = Instance.new("LocalizationTable")
        t:SetEntries({
            { Key = "Greet", Source = "Hello {name}", Context = "", Values = { es = "Hola {name}" } },
            { Key = "", Source = "Play", Context = "", Values = { ["es-es"] = "Jugar" } },
        })
        t.Parent = workspace
        local ts = game:GetService("LocalizationService"):GetTranslatorForLocaleAsync("es-es")
        print(ts:Translate(workspace, "Play"), ts:Translate(workspace, "Quit"))
        print(ts:FormatByKey("Greet", { name = "Ana" }))
        t:SetEntryValue("Greet", "", "", "fr", "Salut {name}")
        print(t:GetTranslator("fr"):FormatByKey("Greet", { name = "Léa" }))
        print(pcall(function() return ts:FormatByKey("Nope") end))
    "##,
    );
    let out = printed(&rt);
    assert_eq!(out[..3], ["Jugar Quit", "Hola Ana", "Salut Léa"]);
    assert!(out[3].starts_with("false"), "{}", out[3]);
}

#[test]
fn world_models_answer_queries() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local world = Instance.new("WorldModel")
        local p = Instance.new("Part")
        p.Size = Vector3.new(2, 2, 2)
        p.CFrame = CFrame.new(0, 0, -10)
        p.Parent = world
        local hit = world:Raycast(Vector3.zero, Vector3.new(0, 0, -20))
        print(hit.Instance == p, hit.Distance, hit.Normal)
        print(world:Raycast(Vector3.zero, Vector3.new(0, 0, 20)))
        print(#world:GetPartBoundsInBox(CFrame.new(0, 0, -8.5), Vector3.one), #world:GetPartBoundsInRadius(Vector3.new(0, 0, -5), 1))
    "##,
    );
    assert_eq!(printed(&rt), ["true 9 0, 0, 1", "nil", "1 0"]);
}

#[test]
fn page_layouts_turn_pages() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local frame = Instance.new("Frame")
        local layout = Instance.new("UIPageLayout")
        layout.Parent = frame
        for i = 1, 3 do
            local page = Instance.new("Frame")
            page.Name = "P" .. i
            page.LayoutOrder = i
            page.Parent = frame
        end
        layout.PageEnter:Connect(function(p)
            print("enter", p.Name)
        end)
        layout:Next()
        print(layout.CurrentPage.Name, frame.P1.Visible, frame.P2.Visible)
        layout:JumpToIndex(2)
        layout:Next()
        print(layout.CurrentPage.Name)
        layout.Circular = true
        layout:Next()
        print(layout.CurrentPage.Name)
    "##,
    );
    assert_eq!(printed(&rt), ["enter P2", "P2 true true", "enter P3", "P3", "enter P1", "P1"]);
}

#[test]
fn page_layouts_slide_to_the_page() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local frame = Instance.new("Frame")
        frame.Name = "Pages"
        frame.Parent = workspace
        local layout = Instance.new("UIPageLayout")
        layout.TweenTime = 1
        layout.Parent = frame
        for i = 1, 3 do
            local page = Instance.new("Frame")
            page.LayoutOrder = i
            page.Parent = frame
        end
        layout:JumpToIndex(2)
    "##,
    );
    let at = || {
        let tree = rt.tree().borrow();
        let frame = tree.find_first_child(tree.workspace(), "Pages").unwrap().unwrap();
        let layout = tree.children(frame).unwrap()[0];
        match tree.get_extra(layout, "PageAt") {
            Ok(Some(playlibre_instance::PropertyValue::Number(n))) => n,
            other => panic!("{other:?}"),
        }
    };
    steps(&rt, 6);
    let midway = at();
    assert!(midway > 0.0 && midway != 2.0, "{midway}");
    steps(&rt, 40);
    assert_eq!(at(), 2.0);
}

#[test]
fn editable_meshes_draw_as_mesh_parts() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local assets = game:GetService("AssetService")
        local mesh = assets:CreateEditableMesh()
        local a = mesh:AddVertex(Vector3.new(0, 0, 0))
        local b = mesh:AddVertex(Vector3.new(4, 0, 0))
        local c = mesh:AddVertex(Vector3.new(0, 2, 6))
        mesh:AddTriangle(a, b, c)
        local part = assets:CreateMeshPartAsync(Content.fromObject(mesh))
        print(part.ClassName, part.Size, string.sub(part.MeshId, 1, 5))
        part.Parent = workspace
        mesh:SetPosition(c, Vector3.new(0, 8, 6))
        task.wait()
        print(part.Size)
    "##,
    );
    steps(&rt, 6);
    assert_eq!(printed(&rt), ["MeshPart 4, 2, 6 tris:", "4, 8, 6"]);
}

#[test]
fn editable_meshes_carry_uvs_and_take_pictures() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local assets = game:GetService("AssetService")
        local mesh = assets:CreateEditableMesh()
        local a = mesh:AddVertex(Vector3.new(0, 0, 0))
        local b = mesh:AddVertex(Vector3.new(2, 0, 0))
        local c = mesh:AddVertex(Vector3.new(0, 2, 0))
        local f = mesh:AddTriangle(a, b, c)
        mesh:SetFaceUVs(f, { mesh:AddUV(Vector2.new(0, 0)), mesh:AddUV(Vector2.new(1, 0)), mesh:AddUV(Vector2.new(0, 1)) })
        local part = Instance.new("MeshPart")
        part.MeshContent = Content.fromObject(mesh)
        print(string.sub(part.MeshId, 1, 6), part.Size)
        local img = assets:CreateEditableImage({ Size = Vector2.new(2, 2) })
        part.TextureContent = Content.fromObject(img)
        print(string.sub(part.TextureID, 1, 11), part.TextureContent.Object == img)
        local decal = Instance.new("Decal")
        decal.ColorMapContent = Content.fromObject(img)
        print(decal.Texture == part.TextureID)
        local copy = assets:CreateEditableMeshAsync(Content.fromObject(mesh))
        print(#copy:GetVertices(), #copy:GetFaces(), copy:GetUV(copy:GetFaceUVs(copy:GetFaces()[1])[2]))
        local again = assets:CreateEditableMeshAsync(part.MeshId)
        print(#again:GetFaces())
        local pic = assets:CreateEditableImageAsync(Content.fromObject(img))
        print(pic.Size)
    "##,
    );
    assert_eq!(printed(&rt), ["tris8: 2, 2, 0.05", "editable:// true", "true", "3 1 1, 0", "1", "2, 2"]);
}

#[test]
fn editable_images_draw_and_reshape() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local img = game:GetService("AssetService"):CreateEditableImage({ Size = Vector2.new(4, 4) })
        img:DrawTriangle(Vector2.new(0, 0), Vector2.new(4, 0), Vector2.new(0, 4), Color3.new(1, 0, 0), 0)
        print(img:ReadPixels(Vector2.zero, Vector2.one)[1], img:ReadPixels(Vector2.new(3, 3), Vector2.one)[1])
        local copy = img:Copy()
        img:Resize(Vector2.new(8, 2))
        print(img.Size, copy.Size)
        img:Crop(Vector2.new(0, 0), Vector2.new(2, 1))
        print(img.Size)
        local dot = game:GetService("AssetService"):CreateEditableImage({ Size = Vector2.new(1, 1) })
        dot:DrawRectangle(Vector2.zero, Vector2.one, Color3.new(0, 0, 1), 0)
        copy:DrawImage(Vector2.new(3, 3), dot, Enum.ImageCombineType.Overwrite)
        print(copy:ReadPixels(Vector2.new(3, 3), Vector2.one)[3])
    "##,
    );
    assert_eq!(printed(&rt), ["1 0", "8, 2 4, 4", "2, 1", "1"]);
}

#[test]
fn editable_meshes_keep_what_they_are_given() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local mesh = game:GetService("AssetService"):CreateEditableMesh()
        local a = mesh:AddVertex(Vector3.new(0, 0, 0))
        local b = mesh:AddVertex(Vector3.new(1, 0, 0))
        local c = mesh:AddVertex(Vector3.new(0, 1, 0))
        local d = mesh:AddVertex(Vector3.new(5, 5, 5))
        local f = mesh:AddTriangle(a, b, c)
        print(#mesh:GetVertices(), #mesh:GetFaces(), mesh:GetPosition(b))
        print(mesh:FindClosestVertex(Vector3.new(4, 4, 4)) == d, #mesh:GetAdjacentVertices(a))
        print(#mesh:RemoveUnused(), #mesh:GetVertices(), table.concat(mesh:GetFaceVertices(f), ","))
    "##,
    );
    assert_eq!(printed(&rt), ["4 1 1, 0, 0", "true 2", "1 3 1,2,3"]);
}

#[test]
fn handle_adornments_tell_the_engine_what_to_draw() {
    use playlibre_instance::PropertyValue;
    let rt = runtime();
    run(
        &rt,
        r##"
        local part = Instance.new("Part")
        part.Name = "Target"
        part.Parent = workspace
        local box = Instance.new("BoxHandleAdornment")
        box.Name = "Box"
        box.Adornee = part
        box.CFrame = CFrame.new(0, 2, 0)
        box.Parent = part
        print(box.Adornee == part, box.CFrame.Position)
        local wire = Instance.new("WireframeHandleAdornment")
        wire.Name = "Wire"
        wire:AddLine(Vector3.zero, Vector3.new(1, 0, 0))
        wire:AddPath({ Vector3.zero, Vector3.yAxis, Vector3.zAxis }, true)
        wire.Parent = part
    "##,
    );
    assert_eq!(printed(&rt), ["true 0, 2, 0"]);
    let tree = rt.tree().borrow();
    let part = tree.find_first_child(tree.workspace(), "Target").unwrap().unwrap();
    let box_ = tree.find_first_child(part, "Box").unwrap().unwrap();
    assert_eq!(tree.get_extra(box_, "playlibre.adornee").unwrap(), Some(PropertyValue::Ref(Some(part))));
    let wire = tree.find_first_child(part, "Wire").unwrap().unwrap();
    match tree.get_extra(wire, "playlibre.lines").unwrap() {
        Some(PropertyValue::String(s)) => assert_eq!(s.split(';').count(), 4),
        other => panic!("{other:?}"),
    }
}

#[test]
fn cameras_roll_and_zoom() {
    let rt = runtime();
    run(
        &rt,
        r##"
        local cam = workspace.CurrentCamera
        cam.CFrame = CFrame.new(0, 0, 10)
        cam.Focus = CFrame.new()
        cam:SetRoll(math.pi / 2)
        print(math.floor(cam:GetRoll() * 100 + 0.5) / 100)
        cam.CFrame = CFrame.lookAt(Vector3.new(0, 0, 10), Vector3.zero)
        cam:Zoom(4)
        print(cam.CFrame.Position)
    "##,
    );
    assert_eq!(printed(&rt), ["1.57", "0, 0, 6"]);
}
