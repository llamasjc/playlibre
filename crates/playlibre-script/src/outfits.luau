-- Outfits: Humanoid:ApplyDescription and what goes with it (accessories
-- put on by scripts, body colours, clothes, faces, body scales and
-- animations), so morph games and "wear this outfit" shops work.
local L, g = ...
local P = L.parts
local add, methods = P.add, P.methods

local LIMB_COLOURS = {
	{ "HeadColor", "HeadColor3", { "Head" } },
	{ "TorsoColor", "TorsoColor3", { "Torso", "UpperTorso", "LowerTorso" } },
	{ "LeftArmColor", "LeftArmColor3", { "Left Arm", "LeftUpperArm", "LeftLowerArm", "LeftHand" } },
	{ "RightArmColor", "RightArmColor3", { "Right Arm", "RightUpperArm", "RightLowerArm", "RightHand" } },
	{ "LeftLegColor", "LeftLegColor3", { "Left Leg", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot" } },
	{ "RightLegColor", "RightLegColor3", { "Right Leg", "RightUpperLeg", "RightLowerLeg", "RightFoot" } },
}
local SCALES = { "HeightScale", "WidthScale", "DepthScale", "HeadScale" }
-- The description's accessory lists and the kind each one is.
local ACCESSORY_LISTS = {
	HatAccessory = "Hat",
	HairAccessory = "Hair",
	FaceAccessory = "Face",
	NeckAccessory = "Neck",
	ShouldersAccessory = "Shoulder",
	FrontAccessory = "Front",
	BackAccessory = "Back",
	WaistAccessory = "Waist",
}
local CLOTHES = {
	{ "Shirt", "Shirt", "ShirtTemplate" },
	{ "Pants", "Pants", "PantsTemplate" },
	{ "GraphicTShirt", "ShirtGraphic", "Graphic" },
}
-- Animate script entries a description's animation packs replace.
local ANIMATIONS = {
	IdleAnimation = "idle",
	WalkAnimation = "walk",
	RunAnimation = "run",
	JumpAnimation = "jump",
	FallAnimation = "fall",
	ClimbAnimation = "climb",
	SwimAnimation = "swim",
	MoodAnimation = "mood",
}

local function read(obj, key)
	local ok, v = pcall(function()
		return obj[key]
	end)
	if ok then
		return v
	end
	return nil
end

local function write(obj, key, v)
	pcall(function()
		obj[key] = v
	end)
end

local function asset_uri(id)
	return string.format("rbxassetid://%d", id)
end

-- The number in an asset address ("rbxassetid://123", "http://...?id=123").
local function id_in(text)
	if type(text) ~= "string" then
		return 0
	end
	local n = string.match(text, "(%d+)%s*$") or string.match(text, "[?&]id=(%d+)")
	return tonumber(n) or 0
end

-- "1, 2,3" -> { 1, 2, 3 }
local function ids_in(list)
	local out = {}
	if type(list) ~= "string" then
		return out
	end
	for n in string.gmatch(list, "%d+") do
		local id = tonumber(n)
		if id and id > 0 and not table.find(out, id) then
			table.insert(out, id)
		end
	end
	return out
end

local function body_part(model, names)
	for _, n in ipairs(names) do
		local p = model:FindFirstChild(n)
		if p and p:IsA("BasePart") then
			return p
		end
	end
	return nil
end

-- Body scales: a description's HeightScale, WidthScale, DepthScale and
-- HeadScale resize the body it is applied to (or the model made from it).
-- What a humanoid wears now is kept with it, so a later description
-- resizes by the difference.
L.body_scales = setmetatable({}, { __mode = "k" })
local function scales_of(hum)
	local s = hum and L.body_scales[hum]
	return s and table.clone(s) or { HeightScale = 1, WidthScale = 1, DepthScale = 1, HeadScale = 1 }
end
local function wanted_scales(desc)
	local out = {}
	for _, k in ipairs(SCALES) do
		local ok, v = pcall(function()
			return desc[k]
		end)
		out[k] = (ok and type(v) == "number" and v > 0) and v or 1
	end
	return out
end
-- Resizes `model`'s body from the scales `from` to `to`, about the root
-- part: body parts by width (X), height (Y) and depth (Z) in the root's
-- frame, the head and what is on it by the head scale, and the joints,
-- attachments and hip height with them, so the body keeps its shape.
local function rescale_body(model, from, to)
	local hum = model:FindFirstChildOfClass("Humanoid")
	local root = model:FindFirstChild("HumanoidRootPart") or model.PrimaryPart
	if not root then
		return
	end
	local body = Vector3.new(to.WidthScale / from.WidthScale, to.HeightScale / from.HeightScale, to.DepthScale / from.DepthScale)
	local head_by = to.HeadScale / from.HeadScale
	if (body - Vector3.one).Magnitude < 1e-6 and math.abs(head_by - 1) < 1e-6 then
		return
	end
	local frame = root.CFrame
	local head = model:FindFirstChild("Head")
	local function on_head(part)
		if part == head then
			return true
		end
		local acc = part.Parent
		return acc and acc:IsA("Accessory") and acc.Parent == model
	end
	local function scale_cf(cf, by)
		return CFrame.new(cf.Position * by) * (cf - cf.Position)
	end
	-- Where the neck is after the body is resized: the head grows from there.
	local neck_old, neck_new
	local torso = model:FindFirstChild("Torso") or model:FindFirstChild("UpperTorso")
	if head then
		local top = torso and (torso.CFrame * CFrame.new(0, torso.Size.Y / 2, 0)).Position
			or (head.CFrame * CFrame.new(0, -head.Size.Y / 2, 0)).Position
		neck_old = top
		neck_new = frame:PointToWorldSpace(frame:PointToObjectSpace(top) * body)
	end
	for _, d in ipairs(model:GetDescendants()) do
		if d:IsA("BasePart") and d ~= root then
			local cf = d.CFrame
			local turn = cf - cf.Position
			if on_head(d) and neck_old then
				d.Size *= head_by
				d.CFrame = CFrame.new(neck_new + (cf.Position - neck_old) * head_by) * turn
			else
				d.Size *= body
				d.CFrame = CFrame.new(frame:PointToWorldSpace(frame:PointToObjectSpace(cf.Position) * body)) * turn
			end
		elseif d:IsA("JointInstance") then
			pcall(function()
				local p0, p1 = d.Part0, d.Part1
				d.C0 = scale_cf(d.C0, (p0 and on_head(p0)) and Vector3.one * head_by or body)
				d.C1 = scale_cf(d.C1, (p1 and on_head(p1)) and Vector3.one * head_by or body)
			end)
		elseif d:IsA("Attachment") then
			pcall(function()
				d.Position *= (d.Parent and d.Parent:IsA("BasePart") and on_head(d.Parent)) and head_by or body
			end)
		end
	end
	root.Size *= body
	if hum then
		pcall(function()
			hum.HipHeight *= body.Y
		end)
		L.body_scales[hum] = table.clone(to)
	end
end
L.rescale_body = rescale_body
L.scales_of = scales_of
L.wanted_scales = wanted_scales

------------------------------------------------------------------------------
-- Accessories: put on by their attachment, as on any character.
------------------------------------------------------------------------------

-- Where the usual attachment points of a body are, on the part they are
-- on, worked out from that part's size (so a resized body keeps them in
-- the right places).
local POINTS = {
	HatAttachment = { { "Head" }, 0, 1, 0 },
	HairAttachment = { { "Head" }, 0, 1, 0 },
	FaceFrontAttachment = { { "Head" }, 0, 0, -1 },
	FaceCenterAttachment = { { "Head" }, 0, 0, 0 },
	NeckAttachment = { { "Torso", "UpperTorso" }, 0, 1, 0 },
	BodyFrontAttachment = { { "Torso", "UpperTorso" }, 0, 0, -1 },
	BodyBackAttachment = { { "Torso", "UpperTorso" }, 0, 0, 1 },
	LeftCollarAttachment = { { "Torso", "UpperTorso" }, -1, 1, 0 },
	RightCollarAttachment = { { "Torso", "UpperTorso" }, 1, 1, 0 },
	WaistFrontAttachment = { { "Torso", "LowerTorso" }, 0, -1, -1 },
	WaistCenterAttachment = { { "Torso", "LowerTorso" }, 0, -1, 0 },
	WaistBackAttachment = { { "Torso", "LowerTorso" }, 0, -1, 1 },
	LeftShoulderAttachment = { { "Left Arm", "LeftUpperArm" }, 0, 1, 0 },
	RightShoulderAttachment = { { "Right Arm", "RightUpperArm" }, 0, 1, 0 },
	LeftGripAttachment = { { "Left Arm", "LeftHand" }, 0, -1, 0 },
	RightGripAttachment = { { "Right Arm", "RightHand" }, 0, -1, 0 },
	LeftFootAttachment = { { "Left Leg", "LeftFoot" }, 0, -1, 0 },
	RightFootAttachment = { { "Right Leg", "RightFoot" }, 0, -1, 0 },
}

-- The body's attachment called `name`, made where it usually is when the
-- body has none.
local function body_attachment(model, name)
	for _, d in ipairs(model:GetDescendants()) do
		if d:IsA("Attachment") and d.Name == name then
			local p = d.Parent
			if p and p:IsA("BasePart") and not p:FindFirstAncestorOfClass("Accessory") then
				return d
			end
		end
	end
	local point = POINTS[name]
	local part = point and body_part(model, point[1])
	if not part then
		return nil
	end
	local a = Instance.new("Attachment")
	a.Name = name
	local s = part.Size
	a.Position = Vector3.new(point[2] * s.X / 2, point[3] * s.Y / 2, point[4] * s.Z / 2)
	a.Parent = part
	return a
end
L.body_attachment = body_attachment

-- Puts `acc` on the character `model`: its handle is welded where its
-- attachment meets the body's attachment of the same name (an old-style
-- hat without one sits on top of the head).
local function attach(model, acc)
	local handle = acc:FindFirstChild("Handle")
	if not (handle and handle:IsA("BasePart")) then
		acc.Parent = model
		return
	end
	local old = handle:FindFirstChild("AccessoryWeld")
	if old then
		old:Destroy()
	end
	local mine, theirs
	for _, c in ipairs(handle:GetChildren()) do
		if c:IsA("Attachment") then
			theirs = body_attachment(model, c.Name)
			if theirs then
				mine = c
				break
			end
		end
	end
	local c0, c1, to
	if mine then
		c0, c1, to = mine.CFrame, theirs.CFrame, theirs.Parent
	else
		to = model:FindFirstChild("Head")
		if not (to and to:IsA("BasePart")) then
			acc.Parent = model
			return
		end
		local point = read(acc, "AttachmentPoint")
		c0 = typeof(point) == "CFrame" and point or CFrame.new()
		c1 = CFrame.new(0, to.Size.Y / 2, 0)
	end
	for _, d in ipairs(acc:GetDescendants()) do
		if d:IsA("BasePart") then
			d.CanCollide = false
			d.Anchored = false
			write(d, "Massless", true)
		end
	end
	handle.CFrame = to.CFrame * c1 * c0:Inverse()
	local w = Instance.new("Weld")
	w.Name = "AccessoryWeld"
	w.Part0 = handle
	w.Part1 = to
	w.C0 = c0
	w.C1 = c1
	w.Parent = handle
	acc.Parent = model
end
L.attach_accessory = attach

-- An accessory a script drops into a character goes on, as it does
-- elsewhere (morph scripts often just clone it in). The engine calls
-- `watch_character` for each new character.
local watched = setmetatable({}, { __mode = "k" })
local function needs_weld(acc)
	local handle = acc:FindFirstChild("Handle")
	if not (handle and handle:IsA("BasePart")) then
		return false
	end
	if handle:FindFirstChild("AccessoryWeld") then
		return false
	end
	for _, d in ipairs(handle:GetChildren()) do
		if d:IsA("JointInstance") or d:IsA("WeldConstraint") then
			return false
		end
	end
	-- (The app's own hats sit on the head by themselves.)
	return handle:GetAttribute("HeadOffset") == nil
end
local function watch(model)
	if watched[model] then
		return
	end
	watched[model] = true
	model.ChildAdded:Connect(function(child)
		if child:IsA("Accessory") and needs_weld(child) then
			task.defer(function()
				if child.Parent == model and needs_weld(child) then
					attach(model, child)
				end
			end)
		end
	end)
end
L.watch_character = watch

------------------------------------------------------------------------------
-- What a humanoid wears, as a description would say it.
------------------------------------------------------------------------------

-- Per humanoid: the values applied from descriptions, and the accessories
-- put on for each asset id.
L.applied = setmetatable({}, { __mode = "k" })

local function record_of(hum)
	local r = L.applied[hum]
	if r then
		return r
	end
	local model = hum.Parent
	r = { values = {}, accessories = {}, emotes = {}, equipped = {} }
	local scales = scales_of(hum)
	for _, k in ipairs(SCALES) do
		r.values[k] = scales[k] or 1
	end
	if model then
		local colours = model:FindFirstChildOfClass("BodyColors")
		for _, c in ipairs(LIMB_COLOURS) do
			local part = body_part(model, c[3])
			local colour = colours and read(colours, c[2]) or (part and part.Color)
			if typeof(colour) == "Color3" then
				r.values[c[1]] = colour
			end
		end
		for _, c in ipairs(CLOTHES) do
			local worn = model:FindFirstChildOfClass(c[2])
			r.values[c[1]] = worn and id_in(read(worn, c[3])) or 0
		end
		local head = model:FindFirstChild("Head")
		local face = head and head:FindFirstChild("face")
		r.values.Face = face and face:IsA("Decal") and id_in(face.Texture) or 0
		local animate = model:FindFirstChild("Animate")
		for key, entry in pairs(ANIMATIONS) do
			local holder = animate and animate:FindFirstChild(entry)
			r.values[key] = holder and holder:GetAttribute("PackId") or 0
		end
	end
	for key in pairs(ACCESSORY_LISTS) do
		r.values[key] = ""
	end
	L.applied[hum] = r
	return r
end

------------------------------------------------------------------------------
-- Putting a description on.
------------------------------------------------------------------------------

local function set_colours(model, desc, r, all)
	local colours = model:FindFirstChildOfClass("BodyColors")
	for _, c in ipairs(LIMB_COLOURS) do
		local want = read(desc, c[1])
		if typeof(want) == "Color3" and (all or r.values[c[1]] ~= want) then
			if not colours then
				colours = Instance.new("BodyColors")
				colours.Parent = model
			end
			write(colours, c[2], want)
			for _, n in ipairs(c[3]) do
				local part = model:FindFirstChild(n)
				if part and part:IsA("BasePart") then
					part.Color = want
				end
			end
			r.values[c[1]] = want
		end
	end
end

local function set_clothes(model, desc, r, all)
	for _, c in ipairs(CLOTHES) do
		local key, class, field = c[1], c[2], c[3]
		local want = tonumber(read(desc, key)) or 0
		if all or want ~= r.values[key] then
			local worn = model:FindFirstChildOfClass(class)
			if want > 0 then
				if not worn then
					worn = Instance.new(class)
					worn.Name = class == "ShirtGraphic" and "Shirt Graphic" or class
					worn.Parent = model
				end
				write(worn, field, asset_uri(want))
			elseif worn and (r.values[key] or 0) > 0 or (all and worn and id_in(read(worn, field)) > 0) then
				worn:Destroy()
			end
			r.values[key] = want
		end
	end
end

local function set_face(model, desc, r, all)
	local want = tonumber(read(desc, "Face")) or 0
	if not all and want == r.values.Face then
		return
	end
	local head = model:FindFirstChild("Head")
	if not head then
		return
	end
	local face = head:FindFirstChild("face")
	if want > 0 then
		if not (face and face:IsA("Decal")) then
			face = Instance.new("Decal")
			face.Name = "face"
			face.Face = Enum.NormalId.Front
			face.Parent = head
		end
		face.Texture = asset_uri(want)
	elseif face and face:IsA("Decal") and (r.values.Face or 0) > 0 then
		face:Destroy()
		face = nil
	end
	-- A face picture takes the place of the usual eyes.
	local hide = face ~= nil and face:IsA("Decal") and face.Texture ~= ""
	for _, n in ipairs({ "LeftEye", "RightEye" }) do
		local eye = model:FindFirstChild(n)
		if eye and eye:IsA("BasePart") then
			eye.Transparency = hide and 1 or 0
		end
	end
	r.values.Face = want
end

local function load_accessory(id)
	local ok, got = pcall(function()
		return game:GetService("InsertService"):LoadAsset(id)
	end)
	if not ok or typeof(got) ~= "Instance" then
		return nil
	end
	if got:IsA("Accessory") then
		return got
	end
	local acc = got:FindFirstChildWhichIsA("Accessory", true)
	if acc then
		acc.Parent = nil
	end
	got:Destroy()
	return acc
end

-- The accessory ids a description asks for: its lists and the ones set
-- with SetAccessories.
local function wanted_accessories(desc)
	local out = {}
	for key in pairs(ACCESSORY_LISTS) do
		for _, id in ipairs(ids_in(read(desc, key))) do
			out[id] = true
		end
	end
	local ok, list = pcall(function()
		return desc:GetAccessories(true)
	end)
	if ok and type(list) == "table" then
		for _, a in ipairs(list) do
			local id = type(a) == "table" and tonumber(a.AssetId)
			if id and id > 0 then
				out[id] = true
			end
		end
	end
	return out
end

local function set_accessories(model, desc, r, reset)
	local want = wanted_accessories(desc)
	if reset then
		for _, acc in ipairs(model:GetChildren()) do
			if acc:IsA("Accessory") then
				acc:Destroy()
			end
		end
		r.accessories = {}
	end
	for id, acc in pairs(r.accessories) do
		if not want[id] then
			if acc.Parent then
				acc:Destroy()
			end
			r.accessories[id] = nil
		end
	end
	for id in pairs(want) do
		local have = r.accessories[id]
		if not (have and have.Parent == model) then
			local acc = load_accessory(id)
			if acc then
				acc:SetAttribute("AssetId", id)
				attach(model, acc)
				r.accessories[id] = acc
			end
		end
	end
	for key in pairs(ACCESSORY_LISTS) do
		r.values[key] = read(desc, key) or ""
	end
end

-- An animation pack: a model holding, for each Animate entry, a value
-- with its Animation objects (as the reference platform's packs are made).
local function set_animations(model, desc, r, all)
	local animate = model:FindFirstChild("Animate")
	for key, entry in pairs(ANIMATIONS) do
		local want = tonumber(read(desc, key)) or 0
		if want > 0 and (all or want ~= r.values[key]) and animate then
			local ok, pack = pcall(function()
				return game:GetService("InsertService"):LoadAsset(want)
			end)
			local from = ok and typeof(pack) == "Instance" and pack:FindFirstChild(entry, true)
			local holder = animate:FindFirstChild(entry)
			if from and holder then
				for _, old in ipairs(holder:GetChildren()) do
					if old:IsA("Animation") then
						old:Destroy()
					end
				end
				for _, a in ipairs(from:GetChildren()) do
					if a:IsA("Animation") then
						a:Clone().Parent = holder
					end
				end
				holder:SetAttribute("PackId", want)
			end
			if ok and typeof(pack) == "Instance" then
				pack:Destroy()
			end
		end
		r.values[key] = want
	end
end

local function apply(hum, desc, reset)
	if typeof(desc) ~= "Instance" or not desc:IsA("HumanoidDescription") then
		error("ApplyDescription needs a HumanoidDescription", 3)
	end
	local model = hum.Parent
	if not model then
		error("the Humanoid must be in a model to wear a description", 3)
	end
	local r = record_of(hum)
	rescale_body(model, scales_of(hum), wanted_scales(desc))
	for _, k in ipairs(SCALES) do
		r.values[k] = read(desc, k) or r.values[k]
	end
	set_colours(model, desc, r, reset)
	set_clothes(model, desc, r, reset)
	set_face(model, desc, r, reset)
	set_accessories(model, desc, r, reset)
	set_animations(model, desc, r, reset)
	for _, k in ipairs({ "BodyTypeScale", "ProportionScale", "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg" }) do
		r.values[k] = read(desc, k)
	end
	local ok, emotes = pcall(function()
		return desc:GetEmotes()
	end)
	r.emotes = ok and emotes or {}
	ok, emotes = pcall(function()
		return desc:GetEquippedEmotes()
	end)
	r.equipped = ok and emotes or {}
	pcall(function()
		hum.ApplyDescriptionFinished:Fire(desc)
	end)
end
L.apply_description = apply

local function applied_description(hum)
	local r = record_of(hum)
	local d = Instance.new("HumanoidDescription")
	L.described[d] = hum.Parent
	for k, v in pairs(r.values) do
		if v ~= nil then
			write(d, k, v)
		end
	end
	local list = {}
	for id, acc in pairs(r.accessories) do
		if acc.Parent == hum.Parent then
			local kind = read(acc, "AccessoryType")
			table.insert(list, {
				AssetId = id,
				AccessoryType = typeof(kind) == "EnumItem" and kind or Enum.AccessoryType.Hat,
				IsLayered = false,
			})
		end
	end
	if #list > 0 then
		pcall(function()
			d:SetAccessories(list, true)
		end)
	end
	pcall(function()
		d:SetEmotes(r.emotes or {})
		d:SetEquippedEmotes(r.equipped or {})
	end)
	return d
end

add(methods, "Humanoid", {
	ApplyDescription = function(self, desc)
		apply(self, desc, false)
	end,
	ApplyDescriptionAsync = function(self, desc)
		apply(self, desc, false)
	end,
	ApplyDescriptionReset = function(self, desc)
		apply(self, desc, true)
	end,
	ApplyDescriptionResetAsync = function(self, desc)
		apply(self, desc, true)
	end,
	ApplyDescriptionClientServer = function(self, desc)
		apply(self, desc, false)
	end,
	GetAppliedDescription = function(self)
		return applied_description(self)
	end,
	AddAccessory = function(self, acc)
		if typeof(acc) ~= "Instance" or not acc:IsA("Accoutrement") then
			error("AddAccessory needs an Accessory", 2)
		end
		local model = self.Parent
		if model then
			watch(model)
			attach(model, acc)
		end
	end,
	RemoveAccessories = function(self)
		local model = self.Parent
		for _, a in ipairs(model and model:GetChildren() or {}) do
			if a:IsA("Accoutrement") then
				a:Destroy()
			end
		end
		local r = L.applied[self]
		if r then
			r.accessories = {}
			for key in pairs(ACCESSORY_LISTS) do
				r.values[key] = ""
			end
		end
	end,
})

-- A model made from a description wears it: a copy of the character the
-- description came from (or of a player's), changed to match.
local plain_create = methods.Players and methods.Players.CreateHumanoidModelFromDescription
add(methods, "Players", {
	CreateHumanoidModelFromDescription = function(self, desc, rig)
		if typeof(desc) ~= "Instance" or not desc:IsA("HumanoidDescription") then
			error("CreateHumanoidModelFromDescription needs a HumanoidDescription", 2)
		end
		local source = L.described[desc]
		local model = plain_create(self, desc, rig)
		local hum = model and model:FindFirstChildOfClass("Humanoid")
		if not hum then
			return model
		end
		local source_hum = source and source:FindFirstChildOfClass("Humanoid")
		if source_hum and L.applied[source_hum] then
			-- Starts out wearing what its source wore.
			local from = L.applied[source_hum]
			local r = { values = table.clone(from.values), accessories = {}, emotes = from.emotes, equipped = from.equipped }
			for id, acc in pairs(from.accessories) do
				local copy = model:FindFirstChild(acc.Name)
				if copy and copy:IsA("Accessory") then
					r.accessories[id] = copy
				end
			end
			L.applied[hum] = r
		end
		-- The copy is the size its source was.
		L.body_scales[hum] = scales_of(source_hum)
		local ok, err = pcall(apply, hum, desc, source == nil)
		if not ok then
			warn(err)
		end
		return model
	end,
})

return nil
