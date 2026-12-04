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
