//! Services, classes, types and library functions from the newer reference API.

use playlibre_instance::InstanceTree;
use playlibre_script::ScriptRuntime;

fn output(src: &str) -> Vec<String> {
    let rt = ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn newer_enums_and_items() {
    assert_eq!(
        output(
            r#"
            print(Enum.Platform.None.Value, Enum.AccessoryType.TShirt.Value, Enum.Font.BuilderSans.Value)
            print(Enum.ProjectionType.Orthographic.Value, #Enum.TextChatCommandMatchMode:GetEnumItems())
            "#
        ),
        ["22 9 46", "1 3"]
    );
}

#[test]
fn every_enum_item_is_an_enum_item() {
    assert_eq!(
        output(
            r#"
            local s = Enum.MeshType.Sphere
            print(typeof(s), tostring(s), s.Name, s.Value, s.EnumType == Enum.MeshType, s:IsA("MeshType"))
            print(Enum.MeshType:FromName("Sphere") == s, Enum.MeshType:FromValue(3) == s)
            local p = Instance.new("Part")
            local m = Instance.new("SpecialMesh")
            m.MeshType = s
            m.Parent = p
            p.Parent = workspace
            print(m.MeshType == s)
            "#
        ),
        ["EnumItem Enum.MeshType.Sphere Sphere 3 true true", "true true", "true"]
    );
}

#[test]
fn encoding_service() {
    assert_eq!(
        output(
            r#"
            local E = game:GetService("EncodingService")
            local b = E:Base64Encode(buffer.fromstring("hello"))
            print(buffer.tostring(b), buffer.tostring(E:Base64Decode(b)))
            local h = E:ComputeStringHash("abc", Enum.HashAlgorithm.Sha256)
            print(#h, string.format("%02x%02x", h:byte(1), h:byte(2)))
            local text = string.rep("abcdef", 1000)
            local z = Enum.CompressionAlgorithm.Zstd
            local c = E:CompressBuffer(buffer.fromstring(text), z)
            print(buffer.len(c) < 1000, E:GetDecompressedBufferSize(c, z), buffer.tostring(E:DecompressBuffer(c, z)) == text)
            "#
        ),
        ["aGVsbG8= hello", "32 ba78", "true 6000 true"]
    );
}

#[test]
fn library_functions() {
    assert_eq!(
        output(
            r#"
            local b = buffer.create(12)
            buffer.writevectorf32x3(b, 0, Vector3.new(1, 2, 3))
            print(buffer.readvectorf32x2(b, 4))
            for a, z in utf8.graphemes("ae\u{301}x") do print(a, z) end
            print(#utf8.nfdnormalize("\u{e9}"), #utf8.nfcnormalize("e\u{301}"))
            debug.setmemorycategory("X")
            print(debug.getmemorycategory())
            local co = coroutine.create(function(a) coroutine.yield() return a * 2 end)
            coroutine.finally(co, function(...) print("done", ...) end)
            coroutine.resume(co, 21)
            coroutine.resume(co)
            local e = coroutine.create(function() error("boom", 0) end)
            coroutine.finally(e, print)
            coroutine.resume(e)
            "#
        ),
        ["2, 3, 0", "1 1", "2 4", "5 5", "3 2", "X", "done finished 42", "error boom"]
    );
}

#[test]
fn services_classes_and_types() {
    assert_eq!(
        output(
            r#"
            local m = game:GetService("MatchmakingService")
            m:SetServerAttribute("a", 5)
            print(m:GetServerAttribute("a"), game:GetService("VirtualUser").Name)
            local a = Instance.new("AnimationPlayer")
            a:Play()
            print(a.IsPlaying, a:IsA("Instance"), Instance.new("ParticleEmitter2D").EmissionMode, Instance.new("Backpack").ClassName)
            print(Color3.new(0, 0, 0):GetContrastRatio(Color3.new(1, 1, 1)), NumberSequenceKeypoint.new(0, 1, 0.5).Envelope)
            local p = Instance.new("Part", workspace)
            local params = RaycastParams.new()
            params.ExcludeInstances = { p }
            print(workspace:Raycast(Vector3.new(0, -5, 0), Vector3.new(0, 10, 0), params))
            print(typeof(InstanceHandle.new(p)), InstanceHandle.new(p):Get() == p)
            local caps = SecurityCapabilities.new(Enum.SecurityCapability.Players)
            print(caps:Contains(Enum.SecurityCapability.Players), caps:Remove(Enum.SecurityCapability.Players):Contains(Enum.SecurityCapability.Players))
            local u = User.fromId(5000000000000)
            print(User.fromString(u:ToString()).Id == u.Id, typeof(CatalogSearchParams.new()))
            "#
        ),
        [
            "5 VirtualUser",
            "true true Enum.ParticleEmitter2DEmissionMode.Point Backpack",
            "21 0.5",
            "nil",
            "InstanceHandle true",
            "true false",
            "true CatalogSearchParams",
        ]
    );
}

#[test]
fn a_copied_mesh_keeps_its_look() {
    assert_eq!(
        output(
            r#"
            local p = Instance.new("Part")
            local m = Instance.new("SpecialMesh")
            m.MeshType = Enum.MeshType.FileMesh
            m.MeshId = "rbxassetid://1"
            m.Scale = Vector3.new(2, 2, 2)
            m.Parent = p
            local c = p:Clone():FindFirstChildOfClass("SpecialMesh")
            print(c.MeshType.Name, c.Scale, c.MeshId)
            c.Scale *= 2
            print(c.MeshType.Name, c.Scale, c.MeshId)
            "#
        ),
        ["FileMesh 2, 2, 2 rbxassetid://1", "FileMesh 4, 4, 4 rbxassetid://1"]
    );
}

#[test]
fn global_wind_is_kept() {
    let rt = ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run("test", "workspace.GlobalWind = Vector3.new(10, 0, 5) print(workspace.GlobalWind)").unwrap();
    let text: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    assert_eq!(text, ["10, 0, 5"]);
    let tree = rt.tree().borrow();
    assert_eq!(
        tree.get_extra(tree.workspace(), "GlobalWind").unwrap(),
        Some(playlibre_instance::PropertyValue::Vec3(playlibre_instance::Vec3::new(10.0, 0.0, 5.0)))
    );
}

#[test]
fn typeof_names_what_the_public_docs_name() {
    assert_eq!(
        output(
            r#"
            print(typeof(Enum), typeof(Enum.Material), typeof(Enum.Material.Wood))
            print(typeof(Rect.new(0, 0, 1, 1)), typeof(Font.fromEnum(Enum.Font.Arial)), typeof(Faces.new()), typeof(Axes.new()))
            print(typeof(Region3.new(Vector3.zero, Vector3.one)), typeof(PathWaypoint.new(Vector3.zero)))
            for _, name in { "RunService", "HttpService", "TweenService", "MarketplaceService", "Players" } do
                assert(typeof(game:GetService(name)) == "Instance", name)
            end
            print(typeof(game:GetService("TweenService"):Create(workspace, TweenInfo.new(1), {})))
            print(typeof({}), typeof(setmetatable({}, {})))
            "#
        ),
        ["Enums Enum EnumItem", "Rect Font Faces Axes", "Region3 PathWaypoint", "Instance", "table table"]
    );
}

#[test]
fn sequences_read_back_whole() {
    assert_eq!(
        output(
            r#"
            local e = Instance.new("ParticleEmitter")
            print(typeof(e.Size), typeof(e.Color), typeof(e.Transparency))
            local size = NumberSequence.new({
                NumberSequenceKeypoint.new(0, 1), NumberSequenceKeypoint.new(0.5, 3), NumberSequenceKeypoint.new(1, 0),
            })
            e.Size = size
            print(e.Size == size, #e.Size.Keypoints, #e:Clone().Size.Keypoints, e.Size.Keypoints[2].Value)
            local beam = Instance.new("Beam")
            beam.Color = ColorSequence.new(Color3.new(1, 0, 0), Color3.new(0, 0, 1))
            print(beam.Color.Keypoints[2].Value == Color3.new(0, 0, 1))
            print(NumberRange.new(1, 2) == NumberRange.new(1, 2), NumberRange.new(1, 2) == NumberRange.new(1, 3))
            "#
        ),
        ["NumberSequence ColorSequence NumberSequence", "true 3 3 3", "true", "true false"]
    );
}

#[test]
fn attributes_hold_fonts_and_enum_items() {
    assert_eq!(
        output(
            r#"
            local p = Instance.new("Part")
            p:SetAttribute("Font", Font.fromEnum(Enum.Font.GothamBold))
            p:SetAttribute("Kind", Enum.Material.Wood)
            print(p:GetAttribute("Font").Weight, p:GetAttribute("Kind") == Enum.Material.Wood)
            "#
        ),
        ["Enum.FontWeight.Bold true"]
    );
}

#[test]
fn receipts_go_to_the_handler_bound_for_them() {
    assert_eq!(
        output(
            r#"
            local market = game:GetService("MarketplaceService")
            local bound = market:BindReceiptHandler(Enum.ReceiptType.DeveloperProduct, function() end, { 1 })
            print(bound.Connected)
            bound:Disconnect()
            print(bound.Connected)
            local avatar = game:GetService("AvatarEditorService")
            print(avatar:GetAccessoryType(Enum.AvatarAssetType.HairAccessory))
            "#
        ),
        ["true", "false", "Enum.AccessoryType.Hair"]
    );
}

#[test]
fn body_movers_tell_their_force() {
    assert_eq!(
        output(
            r#"
            local part = Instance.new("Part")
            part.Parent = workspace
            local push = Instance.new("BodyVelocity")
            push.Velocity = Vector3.new(0, 9, 0)
            push.Parent = part
            print(push:GetLastForce())
            "#
        ),
        ["0, 4000, 0"]
    );
}
