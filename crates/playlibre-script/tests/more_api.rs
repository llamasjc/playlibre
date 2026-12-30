use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};
use playlibre_script::ScriptRuntime;

fn printed(src: &str) -> Vec<String> {
    let mut tree = InstanceTree::new();
    let players = tree.service(ClassKind::Players).unwrap();
    let player = tree.create(ClassKind::Player, "Player1").unwrap();
    tree.set(player, Property::UserId, PropertyValue::Number(7.0)).unwrap();
    tree.set_parent(player, Some(players)).unwrap();
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
    for _ in 0..20 {
        rt.step(0.1);
    }
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn tweens_and_stores_have_instance_members() {
    let out = printed(
        r##"
        local t = game:GetService("TweenService"):Create(Instance.new("Part"), TweenInfo.new(1), {})
        t:SetAttribute("a", 1)
        print(t:GetAttribute("a"), t:IsA("Instance"), type(t.Destroying.Connect))
        t:Destroy()
        local d = game:GetService("DataStoreService"):GetDataStore("x")
        d:SetAsync("k", 5)
        print(d:BatchGetAsync({ "k", "none" }).k, type(game:GetService("Debris").ChildAdded.Connect))
        "##,
    );
    assert_eq!(out, ["1 true function", "5 function"]);
}

#[test]
fn async_names_reach_older_methods() {
    let out = printed(
        r##"
        print(type(game:GetService("InsertService").GetFreeModelsAsync))
        print(type(game:GetService("Players").Player1.LoadCharacterAsync))
        "##,
    );
    assert_eq!(out, ["function", "function"]);
}

#[test]
fn curves_sample_their_keys() {
    let out = printed(
        r##"
        local c = Instance.new("FloatCurve")
        c:InsertKey(FloatCurveKey.new(0, 0, Enum.KeyInterpolationMode.Linear))
        c:InsertKey(FloatCurveKey.new(2, 10, Enum.KeyInterpolationMode.Linear))
        print(c.Length, c:GetValueAtTime(1), c:GetValueAtTime(5), #c:GetKeyIndicesAtTime(1))
        print(c:RemoveKeyAtIndex(1), c.Length)
        local v = Instance.new("Vector3Curve")
        local x = Instance.new("FloatCurve", v)
        x.Name = "X"
        x:SetKeys({ FloatCurveKey.new(0, 3, Enum.KeyInterpolationMode.Constant) })
        local s = v:GetValueAtTime(0)
        print(s[1], s[2])
        local m = Instance.new("MarkerCurve")
        m:InsertMarkerAtTime(1, "hit")
        print(m:GetMarkerAtIndex(1).Value)
        "##,
    );
    assert_eq!(out, ["2 5 10 2", "1 1", "3 nil", "hit"]);
}

#[test]
fn keyframes_hold_poses_and_markers() {
    let out = printed(
        r##"
        local seq = Instance.new("KeyframeSequence")
        local k = Instance.new("Keyframe")
        seq:AddKeyframe(k)
        local p = Instance.new("Pose")
        k:AddPose(p)
        p:AddSubPose(Instance.new("Pose"))
        k:AddMarker(Instance.new("KeyframeMarker"))
        print(#seq:GetKeyframes(), #k:GetPoses(), #p:GetSubPoses(), #k:GetMarkers())
        k:RemovePose(p)
        print(#k:GetPoses())
        "##,
    );
    assert_eq!(out, ["1 1 1 1", "0"]);
}

#[test]
fn path2d_follows_its_points() {
    let out = printed(
        r##"
        local p = Instance.new("Path2D")
        local n = 0
        p.ControlPointChanged:Connect(function() n += 1 end)
        p:SetControlPoints({
            Path2DControlPoint.new(UDim2.fromOffset(0, 0)),
            Path2DControlPoint.new(UDim2.fromOffset(100, 0)),
        })
        task.wait()
        local mid = p:GetPositionOnCurve(0.5)
        print(#p:GetControlPoints(), math.round(mid.X.Offset), math.round(p:GetLength()), n)
        print(p:GetTangentOnCurve(0.5))
        "##,
    );
    assert_eq!(out, ["2 50 100 1", "1, 0"]);
}

#[test]
fn query_descendants_reads_selectors() {
    let out = printed(
        r##"
        local m = Instance.new("Model")
        local a = Instance.new("Part", m)
        a.Name = "A"
        a:AddTag("Fruit")
        a:SetAttribute("Ripe", true)
        local b = Instance.new("Part", a)
        b.Name = "B"
        b.CanCollide = false
        Instance.new("Folder", m)
        print(#m:QueryDescendants("Part"), #m:QueryDescendants(".Fruit"), #m:QueryDescendants("#B"))
        print(#m:QueryDescendants("[CanCollide = false]"), #m:QueryDescendants("[$Ripe = true]"))
        print(#m:QueryDescendants("> Part"), #m:QueryDescendants(":not(Part)"), #m:QueryDescendants("Part:has(> Part)"))
        print(#m:QueryDescendants("Part.Fruit > Part, Folder"))
        a:SetAttribute("Weight", 5)
        print(#m:QueryDescendants("[$Weight > 3]"), #m:QueryDescendants("[$Weight <= 4]"))
        "##,
    );
    assert_eq!(out, ["2 1 1", "1 1", "1 1 1", "2", "1 0"]);
}

#[test]
fn services_have_their_newer_members() {
    let out = printed(
        r##"
        local o = Instance.new("TeleportOptions")
        o:SetTeleportData({ level = 3 })
        print(o:GetTeleportData().level)
        local log = game:GetService("LogService"):GetLogger("game")
        local child = log:GetLogger("shop")
        print(child.FullPath)
        local heard
        log.MessageOut:Connect(function(m) heard = m end)
        child:Info("bought")
        task.wait()
        print(heard)
        workspace:RegisterCollisionGroup("Ghosts")
        print(workspace:IsCollisionGroupRegistered("Ghosts"))
        local rig = Instance.new("HumanoidRigDescription")
        print(#rig:GetJointNames(), #rig:GetR15JointNames(), #rig:GetR6JointNames())
        local node = Instance.new("AnimationNodeDefinition")
        node:AddInputPin("a")
        node:AddInputPin("b")
        node:RemoveInputPin("a")
        print(table.concat(node:GetOrderedInputPinNames(), ","))
        print(game:GetService("RunService"):IsResimulating(), type(game.Close.Connect))
        "##,
    );
    assert_eq!(out, ["3", "game.shop", "bought", "bought", "true", "22 15 6", "b", "false function"]);
}

#[test]
fn collections_follow_their_query() {
    let out = printed(
        r##"
        local cs = game:GetService("CollectionService")
        local folder = Instance.new("Folder", workspace)
        local c = cs:CreateCollection("Part.Fruit", folder)
        local added, removed = 0, 0
        function c.OnAdded() added += 1 end
        function c.OnRemoved() removed += 1 end
        local a = Instance.new("Part")
        a:AddTag("Fruit")
        a.Parent = folder
        task.wait(0.6)
        print(c:GetCount(), added, #cs:GetCollections(a))
        a:RemoveTag("Fruit")
        task.wait(0.6)
        print(c:GetCount(), removed)
        print(pcall(function() c.OnAdded = function() end end))
        c:Destroy()
        "##,
    );
    assert_eq!(out[0], "1 1 1");
    assert_eq!(out[1], "0 1");
    assert!(out[2].starts_with("false"));
}

#[test]
fn ik_controls_turn_their_chains() {
    let out = printed(
        r##"
        local m = Instance.new("Model", workspace)
        local function part(name, y)
            local p = Instance.new("Part", m)
            p.Name = name
            p.Anchored = name == "Base"
            p.CFrame = CFrame.new(0, y, 0)
            return p
        end
        local base, a, b, c = part("Base", 10), part("A", 8), part("B", 6), part("C", 4)
        local js = {}
        for _, pair in ipairs({ { base, a }, { a, b }, { b, c } }) do
            local j = Instance.new("Motor6D", pair[1])
            j.Part0, j.Part1 = pair[1], pair[2]
            j.C0, j.C1 = CFrame.new(0, -1, 0), CFrame.new(0, 1, 0)
            table.insert(js, j)
        end
        local tip = Instance.new("Attachment", c)
        tip.Position = Vector3.new(0, -1, 0)
        local goal = Instance.new("Attachment", workspace.Terrain)
        local ik = Instance.new("IKControl", m)
        ik.ChainRoot, ik.EndEffector, ik.Target, ik.SmoothTime = a, tip, goal, 0
        local function check(kind, cf)
            goal.WorldCFrame = cf
            ik.Type = Enum.IKControlType[kind]
            task.wait(0.3)
            local e = base.CFrame
            for _, j in ipairs(js) do
                e = e * j.C0 * j.Transform * j.C1:Inverse()
            end
            e = e * tip.CFrame
            local g = goal.WorldCFrame
            local to = (g.Position - e.Position).Unit
            print(kind, string.format("%.2f %.2f %.2f", (e.Position - g.Position).Magnitude,
                e.LookVector:Dot(g.LookVector) + e.UpVector:Dot(g.UpVector), e.LookVector:Dot(to)))
        end
        local cf = CFrame.new(2, 6, 1) * CFrame.Angles(0.5, 1, 0)
        print(ik:GetChainCount())
        check("Transform", cf)
        check("Rotation", cf)
        check("LookAt", CFrame.new(5, 2, -3))
        check("Position", CFrame.new(1, 5, 1))
        ik.Enabled = false
        task.wait(0.3)
        print(js[1].Transform == CFrame.new())
        "##,
    );
    assert_eq!(out[0], "3");
    assert!(out[1].starts_with("Transform 0.00 2.00"), "{out:?}");
    assert!(out[2].starts_with("Rotation") && out[2].contains(" 2.00 "), "{out:?}");
    assert!(out[3].ends_with(" 1.00"), "{out:?}");
    assert!(out[4].starts_with("Position 0.00"), "{out:?}");
    assert_eq!(out[5], "true");
}

#[test]
fn caught_engine_errors_are_strings() {
    let out = printed(
        r#"
        local ok, err = pcall(function() return workspace.Nope end)
        print(ok, type(err), err)
        print(select(2, pcall(function() Instance.new("Part").Transparency = {} end)):find("Transparency") ~= nil)
        print(select(2, pcall(function() error("plain") end)))
        print(type(select(2, pcall(error, { code = 1 }))))
        print(xpcall(function() return workspace.Nope end, function(m) return "handled " .. m end))
        print(coroutine.resume(coroutine.create(function() return game:GetService("Nope") end)))
        print(pcall(function() task.wait() return 1, 2 end))
        "#,
    );
    assert_eq!(
        out,
        [
            "false string Nope is not a valid member of Workspace \"Workspace\"",
            "true",
            "test:5: plain",
            "table",
            "false handled Nope is not a valid member of Workspace \"Workspace\"",
            "false 'Nope' is not a valid Service name",
            "true 1 2",
        ]
    );
}

#[test]
fn value_types_compare_by_value() {
    let out = printed(
        r#"
        print(TweenInfo.new(1) == TweenInfo.new(1), TweenInfo.new(1) == TweenInfo.new(2))
        print(NumberSequence.new(1) == NumberSequence.new(1), NumberSequence.new(1) == NumberSequence.new(2))
        print(ColorSequence.new(Color3.new()) == ColorSequence.new(Color3.new()), NumberRange.new(1, 2) == NumberRange.new(1, 2))
        local a, b = wait()
        print(type(a), type(b))
        "#,
    );
    assert_eq!(out, ["true false", "true false", "true true", "number number"]);
}

#[test]
fn motor_transforms_read_back_and_are_heard() {
    let out = printed(
        r##"
        local a, b = Instance.new("Part", workspace), Instance.new("Part", workspace)
        local m = Instance.new("Motor6D", a)
        m.Part0, m.Part1 = a, b
        local t = CFrame.new(1, 2, 3) * CFrame.Angles(0.3, 0.6, 0.9)
        m.Transform = t
        print(m.Transform:FuzzyEq(t, 1e-4))
        local heard = 0
        m:GetPropertyChangedSignal("Transform"):Connect(function() heard += 1 end)
        m.Transform = CFrame.new()
        task.wait()
        print(heard, m.Transform == CFrame.new())
        "##,
    );
    assert_eq!(out, ["true", "1 true"]);
}
