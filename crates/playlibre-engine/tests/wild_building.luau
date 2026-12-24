-- Builds, moves, joins and deletes at random, with the odd impossible number.
task.wait()
local R = Random.new(math.random(1, 2^31 - 1))
local function n(a, b) return R:NextNumber(a, b) end
local function i(a, b) return R:NextInteger(a, b) end
local function pick(t) return t[i(1, #t)] end
local ODD = {0, -1, 1e-6, 1e6, 0.5, 3, 100, 1e12, 0/0, math.huge}
local function num() return if i(1, 12) == 1 then pick(ODD) else n(-20, 20) end
local function v3(r) r = r or 30; return if i(1, 40) == 1 then Vector3.new(num(), num(), num()) else Vector3.new(n(-r, r), n(0, r), n(-r, r)) end
local function cf() return CFrame.new(v3()) * CFrame.Angles(n(-3, 3), n(-3, 3), n(-3, 3)) end
local world = Instance.new("Folder") world.Name = "Chaos" world.Parent = workspace
local kept = {}
local function add(x) kept[#kept + 1] = x return x end
local function any(class)
	for _ = 1, 12 do
		if #kept == 0 then return nil end
		local x = pick(kept)
		if x:IsA(class) then return x end
	end
	return nil
end
local function part()
	local p = Instance.new(pick({"Part", "Part", "Part", "WedgePart", "CornerWedgePart", "TrussPart", "MeshPart", "Seat", "VehicleSeat", "SpawnLocation"}))
	if p:IsA("Part") and p.ClassName == "Part" then p.Shape = pick(Enum.PartType:GetEnumItems()) end
	p.Size = Vector3.new(n(0.05, 12), n(0.05, 12), n(0.05, 12))
	p.CFrame = cf()
	p.Anchored = i(1, 3) == 1
	p.CanCollide = i(1, 4) > 1
	p.Material = pick(Enum.Material:GetEnumItems())
	p.Color = Color3.new(n(0, 1), n(0, 1), n(0, 1))
	p.Parent = any("Model") or world
	return add(p)
end
local function attachment()
	local p = any("BasePart") if not p then return nil end
	local a = Instance.new("Attachment") a.CFrame = CFrame.new(n(-3, 3), n(-3, 3), n(-3, 3)) a.Parent = p
	return add(a)
end
local CONSTRAINTS = {"RopeConstraint", "RodConstraint", "SpringConstraint", "HingeConstraint", "PrismaticConstraint", "CylindricalConstraint", "BallSocketConstraint", "UniversalConstraint", "TorsionSpringConstraint", "PlaneConstraint", "RigidConstraint", "AlignPosition", "AlignOrientation", "LinearVelocity", "AngularVelocity", "VectorForce", "LineForce", "Torque", "Beam", "Trail"}
local EXTRAS = {"ParticleEmitter", "PointLight", "SpotLight", "SurfaceLight", "Fire", "Smoke", "Sparkles", "Decal", "Texture", "Highlight", "SelectionBox", "BillboardGui", "SurfaceGui", "ProximityPrompt", "ClickDetector", "DragDetector", "Sound", "ForceField", "SpecialMesh", "BlockMesh", "Explosion", "BodyVelocity", "BodyPosition", "BodyGyro", "BodyForce", "BodyThrust", "BodyAngularVelocity", "NoCollisionConstraint", "WeldConstraint", "Weld", "Motor6D", "ManualWeld", "Snap", "SurfaceAppearance", "StringValue", "ObjectValue", "IntValue", "CFrameValue", "RemoteEvent", "Configuration", "Tool", "Folder", "Model", "Actor", "WorldModel"}
local PROPS = {
	{"Anchored", function() return i(1, 2) == 1 end}, {"CanCollide", function() return i(1, 2) == 1 end},
	{"CanTouch", function() return i(1, 2) == 1 end}, {"CanQuery", function() return i(1, 2) == 1 end}, {"Massless", function() return i(1, 2) == 1 end},
	{"Transparency", num}, {"Size", function() return v3(8) end}, {"Position", v3}, {"CFrame", cf}, {"Orientation", v3},
	{"AssemblyLinearVelocity", v3}, {"AssemblyAngularVelocity", v3}, {"Enabled", function() return i(1, 2) == 1 end},
	{"Length", num}, {"Stiffness", num}, {"Damping", num}, {"FreeLength", num}, {"LowerAngle", num}, {"UpperAngle", num}, {"LimitsEnabled", function() return i(1, 2) == 1 end},
	{"ActuatorType", function() return pick(Enum.ActuatorType:GetEnumItems()) end}, {"MotorMaxTorque", num}, {"AngularVelocity", num}, {"TargetPosition", num}, {"Speed", num},
	{"MaxForce", num}, {"Health", num}, {"MaxHealth", num}, {"WalkSpeed", num}, {"JumpPower", num}, {"HipHeight", num}, {"Sit", function() return i(1, 2) == 1 end}, {"PlatformStand", function() return i(1, 2) == 1 end},
	{"Name", function() return pick({"a", "HumanoidRootPart", "Head", "", "é", string.rep("x", 50)}) end}, {"C0", cf}, {"C1", cf}, {"Transform", cf}, {"Scale", v3},
	{"CustomPhysicalProperties", function() return PhysicalProperties.new(n(0.01, 10), n(0, 2), n(0, 1)) end}, {"Shape", function() return pick(Enum.PartType:GetEnumItems()) end},
	{"CollisionGroup", function() return pick({"Default", "A", "B"}) end}, {"RootPriority", function() return i(-127, 127) end}, {"Value", num}, {"Archivable", function() return i(1, 2) == 1 end},
	{"PrimaryPart", function() return any("BasePart") end}, {"Part0", function() return any("BasePart") end}, {"Part1", function() return any("BasePart") end}, {"Attachment0", function() return any("Attachment") end}, {"Attachment1", function() return any("Attachment") end}, {"Adornee", function() return any("BasePart") end},
	{"WorldPivot", cf}, {"PivotOffset", cf}, {"Texture", function() return "rbxasset://textures/x.png" end}, {"Rate", num}, {"Brightness", num}, {"Range", num},
}
local CS, TS, PS = game:GetService("CollectionService"), game:GetService("TweenService"), game:GetService("PhysicsService")
pcall(function() PS:RegisterCollisionGroup("A") PS:RegisterCollisionGroup("B") PS:CollisionGroupSetCollidable("A", "B", false) end)
CS:GetInstanceAddedSignal("t"):Connect(function(x) if i(1, 10) == 1 then x:RemoveTag("t") end end)
local function npc()
	local ok, m = pcall(function() return game:GetService("Players"):CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), pick(Enum.HumanoidRigType:GetEnumItems())) end)
	if not ok then
		m = Instance.new("Model")
		for _, name in {"HumanoidRootPart", "Head", "Torso"} do local p = Instance.new("Part") p.Name = name p.CFrame = CFrame.new(0, 5, 0) p.Parent = m end
		Instance.new("Humanoid").Parent = m
	end
	m:PivotTo(cf()) m.Parent = world add(m)
	for _, d in m:GetDescendants() do add(d) end
end
local ops = {
	part, part, part, part, npc, attachment, attachment,
	function() local m = Instance.new("Model") m.Parent = any("Model") or world add(m) end,
	function() local a, b = attachment(), attachment() local c = Instance.new(pick(CONSTRAINTS)) pcall(function() c.Attachment0 = a c.Attachment1 = b end) c.Parent = a or world add(c) end,
	function() local a, b = any("BasePart"), any("BasePart") local c = Instance.new(pick({"Weld", "WeldConstraint", "Motor6D", "Snap", "NoCollisionConstraint", "HingeConstraint"})) pcall(function() c.Part0 = a c.Part1 = b end) c.Parent = a or world add(c) end,
	function() local e = Instance.new(pick(EXTRAS)) e.Parent = any("Instance") or world add(e) end,
	function() for _ = 1, 4 do local x, p = any("Instance"), pick(PROPS) if x then x[p[1]] = p[2]() end end end,
	function() for _ = 1, 4 do local x, p = any("BasePart"), pick(PROPS) if x then pcall(function() x[p[1]] = p[2]() end) end end end,
	function() local x = any("Instance") if x then x.Parent = any("Instance") end end,
	function() local x = any("Instance") if x then x.Parent = nil if i(1, 2) == 1 then task.delay(n(0, 1), function() pcall(function() x.Parent = world end) end) end end end,
	function() local x = any("Instance") if x and i(1, 2) == 1 then x:Destroy() end end,
	function() local x = any("Instance") if x then x:ClearAllChildren() end end,
	function() local x = any("Instance") if x and #x:GetDescendants() < 40 then local c = x:Clone() if c then c.Parent = world add(c) end end end,
	function() local x = any("BasePart") if x then x:BreakJoints() x:ApplyImpulse(v3() * 10) x:ApplyAngularImpulse(v3()) end end,
	function() local x = any("Model") if x then x:ScaleTo(n(0.2, 3)) x:PivotTo(cf()) x:GetBoundingBox() x:MoveTo(v3()) end end,
	function() local x = any("Humanoid") if x then x:MoveTo(v3()) x:ChangeState(pick(Enum.HumanoidStateType:GetEnumItems())) x:TakeDamage(num()) end end,
	function() local x = any("Humanoid") if x then x:EquipTool(any("Tool")) x:UnequipTools() end end,
	function() local s, h = any("Seat") or any("VehicleSeat"), any("Humanoid") if s and h then s:Sit(h) end end,
	function() local x = any("BasePart") if x then TS:Create(x, TweenInfo.new(n(0, 2), pick(Enum.EasingStyle:GetEnumItems()), pick(Enum.EasingDirection:GetEnumItems()), i(-1, 2), i(1, 2) == 1), {CFrame = cf(), Size = Vector3.new(n(0.1, 9), n(0.1, 9), n(0.1, 9))}):Play() end end,
	function() local x = any("BasePart") if x then x.Touched:Connect(function(o) if i(1, 60) == 1 then pick({x, o}):Destroy() end end) end end,
	function() local x = any("Instance") if x then x:SetAttribute("a" .. i(1, 5), pick({1, "s", true, Vector3.new(1, 2, 3), Color3.new(), CFrame.new(), UDim2.new()})) x:AddTag("t") end end,
	function() local a, b = any("BasePart"), any("BasePart") if a and b then local ok, u = pcall(function() return a:UnionAsync({b}) end) if ok and u then u.Parent = world add(u) end end end,
	function() local a, b = any("BasePart"), any("BasePart") if a and b then local ok, u = pcall(function() return a:SubtractAsync({b}) end) if ok and u then u.Parent = world add(u) end end end,
	function() local x = any("BasePart") if x then x:GetTouchingParts() workspace:GetPartsInPart(x) x:GetConnectedParts(true) x:GetJoints() local _ = x.AssemblyRootPart, x.AssemblyMass, x.AssemblyCenterOfMass x:GetMass() end end,
	function() workspace:Raycast(v3(), v3() * 10) workspace:GetPartBoundsInBox(cf(), v3(20)) workspace:Blockcast(cf(), v3(5), v3()) workspace:Spherecast(v3(), n(0.1, 5), v3()) end,
	function() local x = any("BasePart") if x then workspace:Shapecast(x, v3()) x:GetClosestPointOnSurface(v3()) end end,
	function() local t = workspace.Terrain t:FillBall(v3(), n(1, 12), pick({Enum.Material.Grass, Enum.Material.Water, Enum.Material.Air, Enum.Material.Rock})) if i(1, 10) == 1 then t:Clear() end end,
	function() local e = Instance.new("Explosion") e.Position = v3() e.BlastRadius = n(0, 20) e.BlastPressure = num() * 1e4 e.Parent = world end,
	function() local x = any("BasePart") if x then pcall(function() x:SetNetworkOwner(pick(game.Players:GetPlayers())) end) end end,
	function() local p = pick(game.Players:GetPlayers()) if p and p.Character then local c = p.Character local r = i(1, 9) if r == 1 then p:LoadCharacter() elseif r == 2 then c:Destroy() elseif r == 3 then pick(c:GetDescendants()):Destroy() elseif r == 4 then c:BreakJoints() elseif r == 5 then c.Parent = any("Model") elseif r == 6 then add(c) elseif r == 7 then p.Character = any("Model") else c:PivotTo(cf()) end end end,
	function() local p = game:GetService("PathfindingService"):CreatePath() p:ComputeAsync(v3(), v3()) p:GetWaypoints() end,
	function() workspace.Gravity = pick({196.2, 0, -50, 1000}) end,
	function() local a = any("Actor") if a then a:SendMessage("x", 1) end end,
	function() local m, a = any("BasePart"), any("BasePart") if m and a then workspace:BulkMoveTo({m, a}, {cf(), cf()}) m.CFrame = CFrame.lookAt(m.Position, a.Position) end end,
	function() local s = any("Sound") if s then s:Play() s.TimePosition = num() s:Stop() end local e = any("ParticleEmitter") if e then e:Emit(i(0, 200)) e:Clear() end end,
}
local names = {}
local last = {}
local bad = {}
while true do
	for _ = 1, 6 do
		local k = i(1, #ops)
		-- An op may wait (paths, unions): it goes on by itself.
		task.spawn(function()
			local ok, e = pcall(ops[k])
			if not ok then
				e = tostring(e):gsub("^[^:]*:%d+: ", "")
				if not bad[e] then bad[e] = true print("SAID " .. e) end
			end
		end)
	end
	if #kept > 500 then
		for _ = 1, 200 do local x = table.remove(kept, i(1, #kept)) if i(1, 3) > 1 then pcall(function() x:Destroy() end) end end
	end
	if #world:GetDescendants() > 900 then world:ClearAllChildren() table.clear(kept) workspace.Terrain:Clear() end
	task.wait()
end
