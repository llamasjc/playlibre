-- The lenient layer: members that scripts written for other engines reach
-- for and that playlibre has no engine side for yet (or only part of one).
--
-- Reading one gives a sensible default, setting one remembers the value
-- (while the game runs; it isn't saved), events can be connected to (some
-- fire, see `signals`), and methods do the nearest thing playlibre can. The
-- bindings only come here once the real members, properties and children
-- have all said no, so nothing here hides a real member.
--
-- Like names.rs, this file is script-facing names in one place. It is
-- written from the public descriptions of the API style only.

local Enum, g = ...

local L = {}
local player_modules
local NIL = {} -- a default of nil
local store = {} -- per object: what scripts set, and its Lua-made events
-- The object a method is running on, for methods that remember things.
-- Methods read it before they first wait.
local CURRENT

local function async_base(key)
	return type(key) == "string" and #key > 5 and string.sub(key, -5) == "Async" and string.sub(key, 1, -6) or nil
end

local function slot(key)
	local s = store[key]
	if not s then
		s = { values = {}, signals = {}, key_id = key }
		store[key] = s
	end
	return s
end

------------------------------------------------------------------------------
-- Events made in Lua
------------------------------------------------------------------------------

local Signal = {}
Signal.__index = Signal
Signal.__tostring = function()
	return "Signal"
end

local function new_signal()
	return setmetatable({ handlers = {} }, Signal)
end

function Signal:Connect(fn)
	-- (`connected` and `disconnect` are the older spellings.)
	local conn = { Connected = true, connected = true }
	local handler = { fn = fn, conn = conn }
	table.insert(self.handlers, handler)
	conn.Disconnect = function()
		conn.Connected = false
		conn.connected = false
		local i = table.find(self.handlers, handler)
		if i then
			table.remove(self.handlers, i)
		end
	end
	conn.disconnect = conn.Disconnect
	return conn
end
-- Each call desynchronizes first: under an Actor the handler runs in the
-- parallel phase (elsewhere desynchronizing does nothing).
function Signal:ConnectParallel(fn)
	return self:Connect(function(...)
		task.desynchronize()
		return fn(...)
	end)
end
Signal.connect = Signal.Connect

function Signal:Once(fn)
	local conn
	conn = self:Connect(function(...)
		conn:Disconnect()
		fn(...)
	end)
	return conn
end

function Signal:Wait()
	local result
	self:Once(function(...)
		result = table.pack(...)
	end)
	while not result do
		task.wait()
	end
	return table.unpack(result, 1, result.n)
end
Signal.wait = Signal.Wait

function Signal:Fire(...)
	for _, h in ipairs(table.clone(self.handlers)) do
		if h.conn.Connected then
			task.spawn(h.fn, ...)
		end
	end
end

L.new_signal = new_signal

------------------------------------------------------------------------------
-- Enumerations playlibre doesn't have
------------------------------------------------------------------------------

local function make_enum(name, items)
	local by_name, list = {}, {}
	local enum = setmetatable({}, {
		__index = function(_, k)
			local item = by_name[k]
			if item == nil then
				error(tostring(k) .. " is not a valid member of " .. name, 0)
			end
			return item
		end,
		__tostring = function()
			return name
		end,
		__typeof = "Enum",
	})
	local value = 0
	for _, item in ipairs(items) do
		local n = item
		if type(item) == "table" then
			n, value = item[1], item[2]
		end
		local it = L.enum_item(n, value, enum, name)
		by_name[n] = it
		table.insert(list, it)
		value += 1
	end
	by_name.GetEnumItems = function()
		return table.clone(list)
	end
	by_name.FromName = function(_, n)
		return rawget(by_name, n)
	end
	by_name.FromValue = function(_, v)
		for _, it in ipairs(list) do
			if it.Value == v then
				return it
			end
		end
		return nil
	end
	return enum
end

local ENUMS = {
	HumanoidStateType = {
		{ "FallingDown", 0 }, { "Ragdoll", 1 }, { "GettingUp", 2 }, { "Jumping", 3 }, { "Swimming", 4 },
		{ "Freefall", 5 }, { "Flying", 6 }, { "Landed", 7 }, { "Running", 8 }, { "RunningNoPhysics", 10 },
		{ "StrafingNoPhysics", 11 }, { "Climbing", 12 }, { "Seated", 13 }, { "PlatformStanding", 14 },
		{ "Dead", 15 }, { "Physics", 16 }, { "None", 18 },
	},
	RenderPriority = { { "First", 0 }, { "Input", 100 }, { "Camera", 200 }, { "Character", 300 }, { "Last", 2000 } },
	InputType = { "NoInput", "Constant", "Sin" },
	SurfaceType = { "Smooth", "Glue", "Weld", "Studs", "Inlet", "Universal", "Hinge", "Motor", "SteppingMotor", "SmoothNoOutlines" },
	Font = {
		"Legacy", "Arial", "ArialBold", "SourceSans", "SourceSansBold", "SourceSansLight", "SourceSansItalic",
		"Bodoni", "Garamond", "Cartoon", "Code", "Highway", "SciFi", "Arcade", "Fantasy", "Antique",
		"SourceSansSemibold", "Gotham", "GothamMedium", "GothamBold", "GothamBlack", "AmaticSC", "Bangers",
		"Creepster", "DenkOne", "Fondamento", "FredokaOne", "GrenzeGotisch", "IndieFlower", "JosefinSans", "Jura",
		"Kalam", "LuckiestGuy", "Merriweather", "Michroma", "Nunito", "Oswald", "PatrickHand", "PermanentMarker",
		"Roboto", "RobotoCondensed", "RobotoMono", "Sarpanch", "SpecialElite", "TitilliumWeb", "Ubuntu", "Arimo",
		"ArimoBold", { "Unknown", 100 },
	},
	FontWeight = {
		{ "Thin", 100 }, { "ExtraLight", 200 }, { "Light", 300 }, { "Regular", 400 }, { "Medium", 500 },
		{ "SemiBold", 600 }, { "Bold", 700 }, { "ExtraBold", 800 }, { "Heavy", 900 },
	},
	FontStyle = { "Normal", "Italic" },
	SortOrder = { "Name", "Custom", "LayoutOrder" },
	HorizontalAlignment = { "Center", "Left", "Right" },
	VerticalAlignment = { "Center", "Top", "Bottom" },
	AnimationPriority = { "Idle", "Movement", "Action", "Action2", "Action3", "Action4", { "Core", 1000 } },
	CoreGuiType = { "PlayerList", "Health", "Backpack", "Chat", "All", "EmotesMenu", "SelfView", "Captures" },
	ThumbnailType = { "HeadShot", "AvatarBust", "AvatarThumbnail" },
	ThumbnailSize = { "Size48x48", "Size180x180", "Size420x420", "Size60x60", "Size100x100", "Size150x150", "Size352x352" },
	PlaybackState = { "Begin", "Delayed", "Playing", "Paused", "Completed", "Cancelled" },
	TweenStatus = { "Canceled", "Completed" },
	ContextActionResult = { "Sink", "Pass" },
	MouseBehavior = { "Default", "LockCenter", "LockCurrentPosition" },
	AutomaticSize = { "None", "X", "Y", "XY" },
	HumanoidDisplayDistanceType = { "Viewer", "Subject", "None" },
	HumanoidHealthDisplayType = { "DisplayWhenDamaged", "AlwaysOn", "AlwaysOff" },
	HumanoidRigType = { "R6", "R15" },
	TextTruncate = { "None", "AtEnd", "SplitWord" },
	ZIndexBehavior = { "Global", "Sibling" },
	SizeConstraint = { "RelativeXY", "RelativeXX", "RelativeYY" },
	BorderMode = { "Outline", "Middle", "Inset" },
	ScrollingDirection = { { "X", 1 }, { "Y", 2 }, { "XY", 4 } },
	ElasticBehavior = { "WhenScrollable", "Always", "Never" },
	ScrollBarInset = { "None", "ScrollBar", "Always" },
	ScreenInsets = { "None", "DeviceSafeInsets", "CoreUISafeInsets", "TopbarSafeInsets" },
	PreferredInput = { "KeyboardAndMouse", "Gamepad", "Touch" },
	CollisionFidelity = { "Default", "Hull", "Box", "PreciseConvexDecomposition" },
	RenderFidelity = { "Automatic", "Precise", "Performance" },
	MeshType = { "Head", "Torso", "Wedge", "Sphere", "Cylinder", "FileMesh", "Brick", "Prism", "Pyramid", "ParallelRamp", "RightAngleRamp", "CornerWedge" },
	CameraMode = { "Classic", "LockFirstPerson" },
	Technology = { "Legacy", "Voxel", "Compatibility", "ShadowMap", "Future" },
	ProximityPromptStyle = { "Default", "Custom" },
	ProximityPromptExclusivity = { "OnePerButton", "OneGlobally", "AlwaysShow" },
	ProximityPromptInputType = { "Keyboard", "Gamepad", "Touch" },
	InfoType = { { "Asset", 1 }, { "Product", 2 }, { "GamePass", 3 }, { "Subscription", 4 }, { "Bundle", 5 } },
	ProductPurchaseDecision = { "NotProcessedYet", "PurchaseGranted" },
	CurrencyType = { "Default", "Robux", "Tix" },
	MembershipType = { "None", { "Premium", 4 } },
	SortDirection = { "Ascending", "Descending" },
	DevComputerMovementMode = { "UserChoice", "KeyboardMouse", "ClickToMove", "Scriptable" },
	DevTouchMovementMode = { "UserChoice", "Thumbstick", "DPad", "Thumbpad", "ClickToMove", "Scriptable", "DynamicThumbstick" },
	SwipeDirection = { "Right", "Left", "Up", "Down", "None" },
	VibrationMotor = { "Large", "Small", "LeftTrigger", "RightTrigger", "LeftHand", "RightHand" },
	ComputerMovementMode = { "Default", "KeyboardMouse", "ClickToMove" },
	DevCameraOcclusionMode = { "Zoom", "Invisicam" },
	RollOffMode = { "Inverse", "Linear", "LinearSquare", "InverseTapered" },
	Platform = { "Windows", "OSX", "IOS", "Android", "XBoxOne", "PS4", "PS3", "XBox360", "WiiU", "NX", "Ouya", "AndroidTV", "Chromecast", "Linux", "SteamOS", "WebOS", "DOS", "BeOS", "UWP", "None" },
	TeleportType = { "ToPlace", "ToInstance", "ToReservedServer" },
	StartCorner = { "TopLeft", "TopRight", "BottomLeft", "BottomRight" },
	TextDirection = { "Auto", "LeftToRight", "RightToLeft" },
	ResamplerMode = { "Default", "Pixelated" },
	ApplyStrokeMode = { "Contextual", "Border" },
	LineJoinMode = { "Round", "Bevel", "Miter" },
	HighlightDepthMode = { "AlwaysOnTop", "Occluded" },
	ModelStreamingMode = { "Default", "Atomic", "Persistent", "PersistentPerPlayer", "Nonatomic" },
	ModelLevelOfDetail = { "Automatic", "StreamingMesh", "Disabled" },
	ChatVersion = { "LegacyChatService", "TextChatService" },
	HumanoidCollisionType = { "OuterBox", "InnerBox" },
	AlignType = { "Parallel", "Perpendicular" },
	ActuatorRelativeTo = { "Attachment0", "Attachment1", "World" },
	VelocityConstraintMode = { "Line", "Plane", "Vector" },
	SurfaceGuiSizingMode = { "FixedSize", "PixelsPerStud" },
	Limb = { "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg", "Unknown" },
	AccessoryType = { "Unknown", "Hat", "Hair", "Face", "Neck", "Shoulder", "Front", "Back", "Waist" },
	ConnectionState = { "Connected", "Disconnected" },
	DataStoreRequestType = { "GetAsync", "SetIncrementAsync", "UpdateAsync", "GetSortedAsync", "SetIncrementSortedAsync", "OnUpdate" },
	MessageType = { "MessageOutput", "MessageInfo", "MessageWarning", "MessageError" },
	KeyInterpolationMode = { "Constant", "Linear", "Cubic" },
	PoseEasingStyle = { "Linear", "Constant", "Elastic", "Cubic", "Bounce", "CubicV2" },
	PoseEasingDirection = { "In", "Out", "InOut" },
	FilterResult = { "Accepted", "Rejected" },
	ChatPrivacyMode = { "AllUsers", "NoOne", "Friends" },
	UserCFrame = { "Head", "LeftHand", "RightHand", "Floor" },
	DeviceType = { "Unknown", "Desktop", "Tablet", "Phone" },
	FriendStatus = { "Unknown", "NotFriend", "Friend", "FriendRequestSent", "FriendRequestReceived" },
	ExplosionType = { "NoCraters", "Craters" },
	ParticleOrientation = { "FacingCamera", "FacingCameraWorldUp", "VelocityParallel", "VelocityPerpendicular" },
	TextureMode = { "Stretch", "Wrap", "Static" },
}

local function item_list(t)
	local list = {}
	for k, v in pairs(t) do
		if type(v) ~= "function" and (type(v) == "table" or type(v) == "userdata") then
			table.insert(list, v)
		end
	end
	return list
end

-- `database`: every enumeration the reference platform has, as name -> { {item, number} }.
function L.add_enums(lib, database)
	database = database or {}
	for name, items in pairs(ENUMS) do
		if rawget(lib, name) == nil then
			local known = database[name]
			if known then
				local list, seen = table.clone(known), {}
				for _, pair in ipairs(known) do
					seen[pair[1]] = true
				end
				local value = 0
				for _, item in ipairs(items) do
					local n = item
					if type(item) == "table" then
						n, value = item[1], item[2]
					end
					if not seen[n] then
						table.insert(list, { n, value })
					end
					value += 1
				end
				items = list
			end
			rawset(lib, name, make_enum(name, items))
		end
	end
	for name, items in pairs(database) do
		local existing = rawget(lib, name)
		if existing == nil then
			rawset(lib, name, make_enum(name, items))
		elseif getmetatable(existing) == nil then
			-- One of playlibre's: add the items it doesn't have, so scripts
			-- naming them still run (they act like its first item).
			local stand_for = setmetatable({}, {
				__tostring = function()
					return name
				end,
				__typeof = "Enum",
			})
			for _, pair in ipairs(items) do
				if rawget(existing, pair[1]) == nil then
					rawset(existing, pair[1], L.enum_item(pair[1], pair[2], stand_for, name))
				end
			end
			local own = rawget(existing, "GetEnumItems")
			if type(own) == "function" then
				rawset(existing, "GetEnumItems", function(self)
					local list, seen = own(self), {}
					for _, it in ipairs(list) do
						seen[it.Name] = true
					end
					for _, pair in ipairs(items) do
						if not seen[pair[1]] then
							table.insert(list, rawget(existing, pair[1]))
						end
					end
					table.sort(list, function(a, b)
						return a.Value < b.Value
					end)
					return list
				end)
			end
		end
	end
	-- Every enumeration, as a list (`Enum:GetEnums()`).
	if rawget(lib, "GetEnums") == nil then
		rawset(lib, "GetEnums", function()
			local list = {}
			for _, t in pairs(lib) do
				if type(t) == "table" then
					table.insert(list, t)
				end
			end
			table.sort(list, function(a, b)
				return tostring(a) < tostring(b)
			end)
			return list
		end)
	end
	if getmetatable(lib) == nil then
		setmetatable(lib, {
			__tostring = function()
				return "Enums"
			end,
			__typeof = "Enums",
		})
	end
	-- Looking items up by name or number, on every enumeration.
	for name, t in pairs(lib) do
		if type(t) == "table" and getmetatable(t) == nil then
			if rawget(t, "FromName") == nil then
				rawset(t, "FromName", function(_, n)
					local v = rawget(t, n)
					if type(v) == "function" then
						return nil
					end
					return v
				end)
			end
			if rawget(t, "FromValue") == nil then
				rawset(t, "FromValue", function(_, v)
					for _, it in ipairs(item_list(t)) do
						if it.Value == v then
							return it
						end
					end
					return nil
				end)
			end
		end
	end
	-- playlibre's own enumerations print their names, as the others do (an
	-- item's EnumType is its enumeration).
	for name, t in pairs(lib) do
		if type(t) == "table" and getmetatable(t) == nil then
			setmetatable(t, {
				__tostring = function()
					return name
				end,
				__typeof = "Enum",
			})
		end
	end
	if getmetatable(lib) == nil then
		setmetatable(lib, {
			__tostring = function()
				return "Enums"
			end,
		})
	end
end

------------------------------------------------------------------------------
-- Helpers
------------------------------------------------------------------------------

local function service(name)
	return game:GetService(name)
end

local function root_part(model)
	return model and model:FindFirstChild("HumanoidRootPart")
end

local function velocity(part)
	local ok, v = pcall(function()
		return part.AssemblyLinearVelocity
	end)
	return ok and v or Vector3.zero
end

local function viewport()
	local camera = workspace.CurrentCamera
	return camera and camera.ViewportSize or Vector2.new(1280, 720)
end

-- A GUI object's size in pixels, worked out from its UDim2 and its parents'
-- (see gui_layout.rs), and the UI scales around it, multiplied.
local function abs_size(obj)
	return L.abs_size(obj)
end
local function ui_scale(obj)
	return L.ui_scale(obj)
end

-- The reference platform's top bar: screen GUIs start below it unless they ignore the inset.
local GUI_INSET = 58

local function easing(style, default)
	if style == nil then
		return default
	end
	if typeof(style) == "string" then
		return Enum.EasingStyle[style]
	end
	return style
end

local function tween_gui(obj, goal, direction, style, time, override, callback)
	local info = TweenInfo.new(
		time or 1,
		easing(style, Enum.EasingStyle.Quad),
		typeof(direction) == "string" and Enum.EasingDirection[direction] or direction or Enum.EasingDirection.Out
	)
	local tween = service("TweenService"):Create(obj, info, goal)
	tween:Play()
	if callback then
		task.delay(time or 1, callback, Enum.TweenStatus.Completed)
	end
	return true
end

-- A ray from the camera through a pixel on the screen.
local function screen_ray(camera, x, y, depth)
	local size = camera.ViewportSize
	local cf = camera.CFrame
	local orthographic, w, h = L.camera_lens(camera, size.X / math.max(size.Y, 1))
	local nx = (x / math.max(size.X, 1)) * 2 - 1
	local ny = 1 - (y / math.max(size.Y, 1)) * 2
	if orthographic then
		local at = cf.Position + cf.RightVector * (nx * w) + cf.UpVector * (ny * h)
		return Ray.new(at + cf.LookVector * (depth or 0), cf.LookVector)
	end
	local dir = (cf.LookVector + cf.RightVector * (nx * w) + cf.UpVector * (ny * h)).Unit
	return Ray.new(cf.Position + dir * (depth or 0), dir)
end

------------------------------------------------------------------------------
-- Humanoid states
------------------------------------------------------------------------------

local State -- Enum.HumanoidStateType, once the enums are in

local function state_allowed(s, state)
	local e = s.values.__enabled
	return not e or e[state] ~= false
end

-- The state from what `L.humanoid_now` says about the humanoid.
local function state_of(s, health, sit, moving, vy)
	local forced = s.values.__forced
	if forced and (s.values.__forced_until or 0) > time() then
		return forced
	end
	if health <= 0 then
		return State.Dead
	end
	if sit then
		return State.Seated
	end
	if s.values.PlatformStand == true then
		return State.PlatformStanding
	end
	if moving and state_allowed(s, State[moving]) then
		return State[moving]
	end
	if vy then
		if vy > 2 and state_allowed(s, State.Jumping) then
			return State.Jumping
		elseif vy < -2 and state_allowed(s, State.Freefall) then
			return State.Freefall
		end
	end
	return State.Running
end

local function humanoid_state(h, s)
	local _, health, sit, moving, _, vy = L.humanoid_now(h)
	return state_of(s, health, sit, moving, vy)
end

-- States that have an event of their own, fired true on the way in and
-- false on the way out.
local STATE_EVENTS = {
	Jumping = "Jumping",
	Freefall = "FreeFalling",
	GettingUp = "GettingUp",
	PlatformStanding = "PlatformStanding",
	FallingDown = "FallingDown",
	Ragdoll = "Ragdoll",
}

-- Fires the humanoid's state events for this frame. False once it has
-- left the game.
local function state_step(h, s)
	local sig = s.signals
	local up = s.values.__get_up
	if up and time() >= up then
		s.values.__get_up = nil
		h.PlatformStand = false
		s.values.__forced = State.GettingUp
		s.values.__forced_until = time() + 0.5
	end
	-- One look at the humanoid: this runs every frame for every humanoid
	-- a script listens to.
	local parented, health, sit, moving, vx, vy, vz = L.humanoid_now(h)
	local now = state_of(s, health, sit, moving, vy)
	local last = s.last_state or now
	if now ~= last then
		local steps = { now }
		if last == State.Freefall and now == State.Running and state_allowed(s, State.Landed) then
			steps = { State.Landed, now }
		end
		for _, step in ipairs(steps) do
			if sig.StateChanged then
				sig.StateChanged:Fire(last, step)
			end
			local out, into = STATE_EVENTS[last.Name], STATE_EVENTS[step.Name]
			if out and sig[out] then
				sig[out]:Fire(false)
			end
			if into and sig[into] then
				sig[into]:Fire(true)
			end
			last = step
		end
		-- What those events did shows from here on.
		parented, health, sit, moving, vx, vy, vz = L.humanoid_now(h)
	end
	s.last_state = now
	-- Climbing tells how fast it goes up; swimming, how fast it goes.
	local along = now == State.Climbing and sig.Climbing or now == State.Swimming and sig.Swimming
	local last_speed = s.last_speed or -1
	if along then
		local rate = 0
		if vx then
			rate = now == State.Climbing and vy or math.sqrt(vx * vx + vy * vy + vz * vz)
		end
		if math.abs(rate - last_speed) > 0.1 then
			s.last_speed = rate
			along:Fire(rate)
		end
	elseif sig.Running then
		local speed = vx and math.sqrt(vx * vx + vz * vz) or 0
		if math.abs(speed - last_speed) > 0.1 then
			s.last_speed = speed
			sig.Running:Fire(speed)
		end
	end
	return parented
end

-- Every watched humanoid and its slot, in the order they were first
-- watched. One Heartbeat handler steps them all.
local watched = {}
local watch_conn

local function step_watched()
	local n = #watched
	local kept = 0
	for i = 1, n do
		local entry = watched[i]
		local h, s = entry[1], entry[2]
		local ok, alive = true, h.Parent ~= nil
		if alive then
			ok, alive = pcall(state_step, h, s)
		end
		if ok and not alive then
			s.watching = false
		else
			if not ok then
				task.spawn(error, alive, 0)
			end
			kept += 1
			watched[kept] = entry
		end
	end
	-- Humanoids watched by the events just fired were added past `n`.
	for i = n + 1, #watched do
		kept += 1
		watched[kept] = watched[i]
	end
	for i = kept + 1, #watched do
		watched[i] = nil
	end
end

-- Watches a humanoid each frame so its state events fire.
local function watch_humanoid(h, s)
	if s.watching then
		return
	end
	s.watching = true
	s.last_state = humanoid_state(h, s)
	table.insert(watched, { h, s })
	if not watch_conn then
		watch_conn = service("RunService").Heartbeat:Connect(step_watched)
	end
end

------------------------------------------------------------------------------
-- What each kind of object gets. Groups are class names and families
-- (BasePart, GuiObject, GuiButton, ...); "Instance" is everything.
------------------------------------------------------------------------------

local editable_keys = setmetatable({}, { __mode = "k" }) -- EditableImage -> its key (see editable_image)
local props = {} -- group -> name -> default
local getters = {} -- group -> name -> function(self, slot)
local setters = {} -- group -> name -> function(self, value, slot)
local methods = {} -- group -> name -> function(self, ...)
local signals = {} -- group -> name -> true or function(self, signal, slot) that links it up
local enum_default = {} -- the defaults in `props` that stand for an enum item, as "Kind.Item"

local function add(t, group, entries)
	t[group] = t[group] or {}
	for k, v in pairs(entries) do
		t[group][k] = v
		if t == props and type(v) == "string" and v:find("^%u%w+%.%w+$") then
			enum_default[v] = true
		end
	end
end

local function plain_signals(group, list)
	local t = {}
	for _, n in ipairs(list) do
		t[n] = true
	end
	add(signals, group, t)
end

local function stored(s, key, default)
	local v = s.values[key]
	if v == nil then
		return default
	end
	return v
end

-- Instance -------------------------------------------------------------------

add(props, "Instance", { Archivable = true })
add(methods, "Instance", {
	GetDebugId = function(self)
		return tostring(self)
	end,
	IsPropertyModified = function()
		return false
	end,
	ResetPropertyToDefault = function() end,
	GetStyled = function()
		return nil
	end,
})

-- Parts ----------------------------------------------------------------------

local surfaces = {}
for _, face in ipairs({ "Top", "Bottom", "Front", "Back", "Left", "Right" }) do
	surfaces[face .. "Surface"] = "SurfaceType.Smooth"
	surfaces[face .. "SurfaceInput"] = "InputType.NoInput"
	surfaces[face .. "ParamA"] = -0.5
	surfaces[face .. "ParamB"] = 0.5
end
add(props, "BasePart", surfaces)
add(props, "BasePart", {
	PivotOffset = CFrame.new(),
	Locked = false,
	Massless = false,
	LocalTransparencyModifier = 0,
	RootPriority = 0,
	CollisionGroupId = 0,
	Elasticity = 0.5,
	Friction = 0.3,
	ReceiveAge = 0,
	ResizeIncrement = 1,
	TextureID = "",
	DoubleSided = false,
	EnableFluidForces = true,
	AudioCanCollide = true,
	CollisionFidelity = "CollisionFidelity.Default",
	RenderFidelity = "RenderFidelity.Automatic",
	FormFactor = NIL,
})
add(getters, "BasePart", {
	CustomPhysicalProperties = function(self)
		return L.get_physical(self)
	end,
	Velocity = function(self)
		return velocity(self)
	end,
	RotVelocity = function(self)
		return self.AssemblyAngularVelocity
	end,
	Rotation = function(self)
		return self.Orientation
	end,
	Mass = function(self)
		return self:GetMass()
	end,
	MeshSize = function(self)
		return self.Size
	end,
})
add(setters, "BasePart", {
	CustomPhysicalProperties = function(self, v)
		L.set_physical(self, v)
	end,
	Velocity = function(self, v)
		self.AssemblyLinearVelocity = v
	end,
	RotVelocity = function(self, v)
		self.AssemblyAngularVelocity = v
	end,
	Rotation = function(self, v)
		self.Orientation = v
	end,
})
add(methods, "BasePart", {
	CanCollideWith = function(self, other)
		return self.CanCollide and other.CanCollide
	end,
	Resize = function()
		return true
	end,
	BreakJoints = function(self)
		for _, child in ipairs(self:GetChildren()) do
			if child:IsA("JointInstance") or child:IsA("WeldConstraint") then
				child:Destroy()
			end
		end
	end,
	GetRootPart = function(self)
		return self
	end,
	IsGrounded = function(self)
		return self.Anchored
	end,
	GetNetworkOwner = function()
		return nil
	end,
	SetNetworkOwner = function() end,
	SetNetworkOwnershipAuto = function() end,
	CanSetNetworkOwnership = function()
		return true, nil
	end,
	GetRenderCFrame = function(self)
		return self.CFrame
	end,
})

-- Models ---------------------------------------------------------------------

add(props, "Model", {
	LevelOfDetail = "ModelLevelOfDetail.Automatic",
	ModelStreamingMode = "ModelStreamingMode.Default",
})
add(methods, "Model", {
	GetScale = function()
		return stored(CURRENT, "__scale", 1)
	end,
	ScaleTo = function(self, scale)
		local s = CURRENT
		if typeof(scale) ~= "number" or scale <= 0 then
			error("ScaleTo expects a number above 0", 2)
		end
		local by = scale / stored(s, "__scale", 1)
		local pivot = self:GetPivot().Position
		-- Like the reference platform: parts, and everything that places things relative to
		-- them (joint offsets, attachments, meshes, hip height), scale together,
		-- so a scaled rig keeps its shape when animated.
		local function scaled(cf)
			return CFrame.new(cf.Position * by) * (CFrame.new(cf.Position):Inverse() * cf)
		end
		for _, d in ipairs(self:GetDescendants()) do
			if d:IsA("BasePart") then
				local cf = d.CFrame
				local turn = CFrame.new(cf.Position):Inverse() * cf
				d.Size *= by
				d.CFrame = CFrame.new(pivot + (cf.Position - pivot) * by) * turn
			elseif d:IsA("JointInstance") then
				pcall(function()
					d.C0 = scaled(d.C0)
					d.C1 = scaled(d.C1)
				end)
			elseif d:IsA("Attachment") then
				pcall(function()
					d.Position *= by
				end)
			elseif d:IsA("SpecialMesh") or d:IsA("BlockMesh") or d:IsA("CylinderMesh") then
				pcall(function()
					local kind = d:IsA("SpecialMesh") and d.MeshType.Name
					if kind == "FileMesh" or kind == "Head" then
						d.Scale *= by
					end
					d.Offset *= by
				end)
			elseif d:IsA("Humanoid") then
				pcall(function()
					d.HipHeight *= by
				end)
			end
		end
		s.values.__scale = scale
	end,
	GetModelCFrame = function(self)
		return self:GetPivot()
	end,
	GetPrimaryPartCFrame = function(self)
		return self.PrimaryPart and self.PrimaryPart.CFrame or self:GetPivot()
	end,
	BreakJoints = function(self)
		for _, d in ipairs(self:GetDescendants()) do
			if d:IsA("JointInstance") or d:IsA("WeldConstraint") then
				d:Destroy()
			end
		end
	end,
	AddPersistentPlayer = function() end,
	RemovePersistentPlayer = function() end,
})

-- Workspace ------------------------------------------------------------------

add(props, "Workspace", {
	StreamingEnabled = false,
	FilteringEnabled = true,
	AllowThirdPartySales = false,
	GlobalWind = Vector3.zero,
	AirDensity = 0.0012,
	TouchesUseCollisionGroups = false,
	SignalBehavior = NIL,
})
add(methods, "Workspace", {
	GetServerTimeNow = function()
		return tick()
	end,
	GetRealPhysicsFPS = function()
		return 60
	end,
	GetNumAwakeParts = function(self)
		local n = 0
		for _, d in ipairs(self:GetDescendants()) do
			if d:IsA("BasePart") and not d.Anchored then
				n += 1
			end
		end
		return n
	end,
	PGSIsEnabled = function()
		return true
	end,
	FindPartsInRegion3 = function(_, region, ignore, max)
		local params = OverlapParams.new()
		if ignore then
			params.FilterDescendantsInstances = { ignore }
		end
		local found = workspace:GetPartBoundsInBox(region.CFrame, region.Size, params)
		if max and #found > max then
			found = table.move(found, 1, max, 1, {})
		end
		return found
	end,
	FindPartsInRegion3WithIgnoreList = function(_, region, ignore, max)
		local params = OverlapParams.new()
		params.FilterDescendantsInstances = ignore or {}
		local found = workspace:GetPartBoundsInBox(region.CFrame, region.Size, params)
		if max and #found > max then
			found = table.move(found, 1, max, 1, {})
		end
		return found
	end,
	FindPartsInRegion3WithWhiteList = function(_, region, list, max)
		local params = OverlapParams.new()
		params.FilterType = Enum.RaycastFilterType.Include
		params.FilterDescendantsInstances = list or {}
		local found = workspace:GetPartBoundsInBox(region.CFrame, region.Size, params)
		if max and #found > max then
			found = table.move(found, 1, max, 1, {})
		end
		return found
	end,
	IsRegion3Empty = function(_, region, ignore)
		return #workspace:FindPartsInRegion3(region, ignore, 1) == 0
	end,
})

-- Humanoids ------------------------------------------------------------------

local LIMBS = {
	Head = { "Head" },
	Torso = { "Torso", "UpperTorso", "LowerTorso" },
	LeftArm = { "Left Arm", "LeftUpperArm", "LeftLowerArm", "LeftHand" },
	RightArm = { "Right Arm", "RightUpperArm", "RightLowerArm", "RightHand" },
	LeftLeg = { "Left Leg", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot" },
	RightLeg = { "Right Leg", "RightUpperLeg", "RightLowerLeg", "RightFoot" },
}

add(props, "Humanoid", {
	HipHeight = 2,
	AutoRotate = true,
	UseJumpPower = true,
	JumpHeight = 7.2,
	DisplayDistanceType = "HumanoidDisplayDistanceType.Viewer",
	HealthDisplayType = "HumanoidHealthDisplayType.DisplayWhenDamaged",
	NameDisplayDistance = 100,
	HealthDisplayDistance = 100,
	RequiresNeck = true,
	BreakJointsOnDeath = true,
	PlatformStand = false,
	MaxSlopeAngle = 89,
	EvaluateStateMachine = true,
	RigType = "HumanoidRigType.R15",
	AutoJumpEnabled = true,
	CameraOffset = Vector3.zero,
	TargetPoint = Vector3.zero,
	CollisionType = "HumanoidCollisionType.InnerBox",
})
-- Ahead and right across the ground, as the camera looks.
function L.camera_ways()
	local cam = workspace.CurrentCamera
	local cf = cam and cam.CFrame or CFrame.identity
	local flat = Vector3.new(cf.LookVector.X, 0, cf.LookVector.Z)
	if flat.Magnitude < 1e-3 then
		flat = Vector3.new(cf.RightVector.Z, 0, -cf.RightVector.X)
	end
	flat = if flat.Magnitude > 1e-3 then flat.Unit else Vector3.new(0, 0, -1)
	return flat, Vector3.new(-flat.Z, 0, flat.X)
end

add(getters, "Humanoid", {
	RootPart = function(self)
		return root_part(self.Parent)
	end,
	FloorMaterial = function(self, s)
		local state = humanoid_state(self, s)
		if state == State.Jumping or state == State.Freefall then
			return Enum.Material.Air or Enum.Material.Plastic
		end
		local root = root_part(self.Parent)
		if root then
			local params = RaycastParams.new()
			params.FilterDescendantsInstances = { self.Parent }
			local hit = workspace:Raycast(root.Position, Vector3.new(0, -6, 0), params)
			if hit then
				return hit.Material
			end
		end
		return Enum.Material.Air or Enum.Material.Plastic
	end,
	WalkToPoint = function(self, s)
		return stored(s, "WalkToPoint", Vector3.zero)
	end,
	WalkToPart = function(self)
		return L.walk_to_part(self)
	end,
})
add(setters, "Humanoid", {
	WalkToPoint = function(self, v, s)
		s.values.WalkToPoint = v
		self:MoveTo(v, L.walk_to_part(self))
	end,
	WalkToPart = function(self, part, s)
		self:MoveTo(stored(s, "WalkToPoint", Vector3.zero), part)
	end,
})
add(methods, "Humanoid", {
	GetState = function(self)
		return humanoid_state(self, CURRENT)
	end,
	ChangeState = function(self, state)
		local s = CURRENT
		if State:FromName(tostring(state and state.Name)) ~= state then
			error("ChangeState expects a HumanoidStateType", 2)
		end
		if not state_allowed(s, state) then
			return
		end
		watch_humanoid(self, s)
		local hold = 0.25
		s.values.__get_up = nil
		if state == State.Jumping then
			self.Jump = true
		elseif state == State.Dead then
			self.Health = 0
		elseif state == State.Physics or state == State.PlatformStanding or state == State.Ragdoll then
			self.PlatformStand = true
			hold = math.huge
		elseif state == State.FallingDown then
			self.PlatformStand = true
			hold = math.huge
			s.values.__get_up = time() + 1
		elseif self.PlatformStand and state ~= State.Seated then
			self.PlatformStand = false
		end
		s.values.__forced = state
		s.values.__forced_until = time() + hold
		state_step(self, s)
	end,
	SetStateEnabled = function(self, state, enabled)
		local s = CURRENT
		s.values.__enabled = s.values.__enabled or {}
		enabled = enabled ~= false
		local was = s.values.__enabled[state] ~= false
		s.values.__enabled[state] = enabled
		local engine = { Jumping = "playlibre.no_jump", Climbing = "playlibre.no_climb", Swimming = "playlibre.no_swim" }
		local key = typeof(state) == "EnumItem" and engine[state.Name]
		if key then
			L.keep(self, key, if enabled then nil else true)
		end
		if was ~= enabled and s.signals.StateEnabledChanged then
			s.signals.StateEnabledChanged:Fire(state, enabled)
		end
	end,
	GetStateEnabled = function(_, state)
		local e = CURRENT.values.__enabled
		return not e or e[state] ~= false
	end,
	Move = function(self, direction, relative)
		if relative then
			local ahead, right = L.camera_ways()
			direction = right * direction.X - ahead * direction.Z + Vector3.yAxis * direction.Y
		end
		L.move_along(self, direction)
	end,
	GetMoveVelocity = function(self)
		local root = root_part(self.Parent)
		local v = root and velocity(root) or Vector3.zero
		return Vector3.new(v.X, 0, v.Z)
	end,
	GetAccessories = function(self)
		local out = {}
		if self.Parent then
			for _, child in ipairs(self.Parent:GetChildren()) do
				if child:IsA("Accessory") then
					table.insert(out, child)
				end
			end
		end
		return out
	end,
	AddAccessory = function(self, accessory)
		accessory.Parent = self.Parent
	end,
	RemoveAccessories = function(self)
		for _, a in ipairs(self:GetAccessories()) do
			a:Destroy()
		end
	end,
	GetLimb = function(_, part)
		local name = typeof(part) == "Instance" and part.Name or ""
		for limb, names in pairs(LIMBS) do
			if table.find(names, name) then
				return Enum.Limb[limb]
			end
		end
		return Enum.Limb.Unknown
	end,
	ApplyDescription = function() end,
	ApplyDescriptionReset = function() end,
	BuildRigFromAttachments = function() end,
	GetBodyPartR15 = function(_, part)
		local name = typeof(part) == "Instance" and part.Name or ""
		local ok, item = pcall(function()
			return Enum.BodyPartR15[name]
		end)
		if ok and item then
			return item
		end
		return Enum.BodyPartR15.Unknown
	end,
	ReplaceBodyPartR15 = function()
		return false
	end,
})
local function state_signal(self, _, s)
	watch_humanoid(self, s)
end
add(signals, "Humanoid", {
	StateChanged = state_signal,
	Running = state_signal,
	Jumping = state_signal,
	FreeFalling = state_signal,
	Climbing = state_signal,
	GettingUp = state_signal,
	Swimming = state_signal,
	Strafing = true,
	PlatformStanding = state_signal,
	FallingDown = state_signal,
	Ragdoll = state_signal,
	StateEnabledChanged = true,
	AnimationPlayed = true,
	Touched = true,
	ApplyDescriptionFinished = true,
})

-- GUI ------------------------------------------------------------------------

local ENTITIES = { lt = "<", gt = ">", quot = '"', apos = "'", amp = "&" }
function L.font_text(font)
	return font.Weight.Name .. " " .. font.Style.Name .. " " .. tostring(font.Family)
end
-- What rich text shows: the text without its tags.
local function plain_text(text)
	text = string.gsub(text, "<br%s*/?>", "\n")
	text = string.gsub(text, "<!%-%-.-%-%->", "")
	text = string.gsub(text, "</?%a[^<>]*>", "")
	text = string.gsub(text, "&(%a+);", ENTITIES)
	return text
end
L.plain_text = plain_text

-- An object's size as drawn when something besides its Size decides it.
local function real_size(obj, held)
	if
		held
		or obj.AutomaticSize ~= Enum.AutomaticSize.None
		or obj:FindFirstChildOfClass("UISizeConstraint")
		or obj:FindFirstChildOfClass("UIAspectRatioConstraint")
	then
		return L.drawn_size(obj)
	end
	return abs_size(obj)
end

-- The size inside an object's padding, and that padding.
local function inner_size(obj)
	local size = obj:IsA("GuiObject") and real_size(obj) or L.drawn_size(obj)
	local pad = obj:FindFirstChildOfClass("UIPadding")
	if not pad then
		return size, Vector2.zero
	end
	local k = ui_scale(obj)
	local pads = Vector2.new(
		(pad.PaddingLeft.Scale + pad.PaddingRight.Scale) * size.X + (pad.PaddingLeft.Offset + pad.PaddingRight.Offset) * k,
		(pad.PaddingTop.Scale + pad.PaddingBottom.Scale) * size.Y + (pad.PaddingTop.Offset + pad.PaddingBottom.Offset) * k
	)
	return Vector2.new(math.max(size.X - pads.X, 0), math.max(size.Y - pads.Y, 0)), pads
end

local function text_bounds(self)
	local ok, text = pcall(function()
		return self.ContentText
	end)
	if not ok or text == "" then
		return Vector2.zero
	end
	local size = self.TextSize or 14
	local font = L.font_text(self.FontFace)
	local measure = service("TextService")
	local function at(size, width)
		return measure:GetTextSize(text, size, font, Vector2.new(width, math.huge))
	end
	if self.TextScaled then
		local room = inner_size(self)
		local limit = self:FindFirstChildOfClass("UITextSizeConstraint")
		local least, most = limit and limit.MinTextSize or 1, limit and limit.MaxTextSize or 100
		while most > least do
			local mid = math.ceil((least + most) / 2)
			local bounds = at(mid, room.X)
			if bounds.X <= room.X + 0.5 and bounds.Y <= room.Y + 0.5 then
				least = mid
			else
				most = mid - 1
			end
		end
		return at(least, room.X)
	end
	return at(size, self.TextWrapped and inner_size(self).X or math.huge)
end

add(props, "GuiObject", {
	Rotation = 0,
	BorderColor3 = Color3.fromRGB(27, 42, 53),
	BorderMode = "BorderMode.Outline",
	ClipsDescendants = false,
	Active = false,
	Selectable = false,
	SizeConstraint = "SizeConstraint.RelativeXY",
	AutomaticSize = "AutomaticSize.None",
	Interactable = true,
	SelectionImageObject = NIL,
	SelectionOrder = 0,
	NextSelectionUp = NIL,
	NextSelectionDown = NIL,
	NextSelectionLeft = NIL,
	NextSelectionRight = NIL,
	Style = NIL,
	AutoLocalize = true,
	RootLocalizationTable = NIL,
	Font = "Font.SourceSans",
	RichText = false,
	TextStrokeTransparency = 1,
	TextStrokeColor3 = Color3.new(0, 0, 0),
	TextTruncate = "TextTruncate.None",
	LineHeight = 1,
	MaxVisibleGraphemes = -1,
	TextDirection = "TextDirection.Auto",
	AutoButtonColor = true,
	Modal = false,
	Selected = false,
	CursorPosition = -1,
	SelectionStart = -1,
	MultiLine = false,
	TextEditable = true,
	ShowNativeInput = true,
	ResampleMode = "ResamplerMode.Default",
	SliceCenter = NIL,
	SliceScale = 1,
	TileSize = NIL,
	HoverImage = "",
	PressedImage = "",
	ScrollBarImageColor3 = Color3.new(1, 1, 1),
	ScrollBarImageTransparency = 0,
	ScrollingDirection = "ScrollingDirection.XY",
	ElasticBehavior = "ElasticBehavior.WhenScrollable",
	VerticalScrollBarInset = "ScrollBarInset.None",
	HorizontalScrollBarInset = "ScrollBarInset.None",
	AutomaticCanvasSize = "AutomaticSize.None",
	TopImage = "rbxasset://textures/ui/Scroll/scroll-top.png",
	MidImage = "rbxasset://textures/ui/Scroll/scroll-middle.png",
	BottomImage = "rbxasset://textures/ui/Scroll/scroll-bottom.png",
	ScrollingEnabled = true,
})
local function keep_face(self, f)
	if type(f) == "table" and f.Weight and f.Style then
		L.keep(self, "playlibre.face", L.font_text(f))
	end
end
add(setters, "GuiObject", {
	Font = function(self, v, s)
		if type(v) == "string" then
			v = Enum.Font[v]
		end
		s.values.Font = v
		s.values.FontFace = nil
		local ok, f = pcall(Font.fromEnum, v)
		keep_face(self, ok and f or nil)
	end,
	FontFace = function(self, v, s)
		s.values.FontFace = v
		keep_face(self, v)
		local family = type(v) == "table" and tostring(v.Family) or ""
		local name = string.match(family, "([^/]+)$") or ""
		name = string.gsub(name, "%.json$", "")
		local bold = type(v) == "table" and v.Bold
		local item = bold and Enum.Font:FromName(name .. "Bold") or Enum.Font:FromName(name)
		if item then
			s.values.Font = item
		end
	end,
})
add(getters, "GuiObject", {
	AbsoluteSize = function(self)
		return L.drawn_size(self)
	end,
	AbsolutePosition = function(self)
		return L.drawn_place(self)
	end,
	AbsoluteRotation = function(self)
		local r, at = 0, self
		while at ~= nil and at:IsA("GuiObject") do
			r += at.Rotation
			at = at.Parent
		end
		return r
	end,
	FontFace = function(self, s)
		return stored(s, "FontFace", nil) or Font.fromEnum(stored(s, "Font", Enum.Font.SourceSans))
	end,
	ContentText = function(self)
		local text = self.Text
		if self.RichText then
			return plain_text(text)
		end
		return text
	end,
	TextBounds = function(self)
		return text_bounds(self)
	end,
	TextFits = function(self)
		local bounds, size = text_bounds(self), abs_size(self)
		return bounds.X <= size.X + 0.5 and bounds.Y <= size.Y + 0.5
	end,
	IsLoaded = function()
		return true
	end,
	GuiState = function()
		return NIL
	end,
})
add(methods, "GuiObject", {
	TweenPosition = function(self, position, direction, style, time, override, callback)
		return tween_gui(self, { Position = position }, direction, style, time, override, callback)
	end,
	TweenSize = function(self, size, direction, style, time, override, callback)
		return tween_gui(self, { Size = size }, direction, style, time, override, callback)
	end,
	TweenSizeAndPosition = function(self, size, position, direction, style, time, override, callback)
		return tween_gui(self, { Size = size, Position = position }, direction, style, time, override, callback)
	end,
	CaptureFocus = function() end,
	ReleaseFocus = function() end,
	IsFocused = function()
		return false
	end,
	ScrollToTop = function() end,
})
plain_signals("GuiObject", {
	"InputBegan", "InputEnded", "InputChanged", "MouseMoved", "MouseWheelForward", "MouseWheelBackward",
	"TouchTap", "TouchLongPress", "TouchPan", "TouchPinch", "TouchRotate", "TouchSwipe", "SelectionGained",
	"SelectionLost", "SelectionChanged", "ReturnPressedFromOnScreenKeyboard",
})
add(signals, "GuiButton", {
	MouseButton1Down = true,
	MouseButton1Up = true,
	MouseButton2Click = true,
	MouseButton2Down = true,
	MouseButton2Up = true,
})

add(props, "LayerCollector", {
	IgnoreGuiInset = false,
	DisplayOrder = 0,
	ZIndexBehavior = "ZIndexBehavior.Sibling",
	ScreenInsets = "ScreenInsets.CoreUISafeInsets",
	ClipToDeviceSafeArea = true,
	SafeAreaCompatibility = NIL,
	OnTopOfCoreBlur = false,
	SizingMode = "SurfaceGuiSizingMode.FixedSize",
	PixelsPerStud = 50,
	CanvasSize = Vector2.new(800, 600),
	Face = "NormalId.Front",
	LightInfluence = 1,
	Brightness = 1,
	Adornee = NIL,
	MaxDistance = 0,
})
add(getters, "LayerCollector", {
	AbsoluteSize = function(self)
		return L.drawn_size(self)
	end,
	AbsolutePosition = function(self)
		return L.drawn_place(self)
	end,
})

local layout = {
	SortOrder = "SortOrder.LayoutOrder",
	HorizontalAlignment = "HorizontalAlignment.Left",
	VerticalAlignment = "VerticalAlignment.Top",
	Wraps = false,
	StartCorner = "StartCorner.TopLeft",
	FillDirectionMaxCells = 0,
}
local function in_layout(self)
	local list = {}
	for _, child in self.Parent:GetChildren() do
		if child:IsA("GuiObject") and child.Visible then
			table.insert(list, child)
		end
	end
	return list
end

-- A grid's cell and gap sizes, and how many columns and rows it has.
local function grid_cells(self)
	local within = inner_size(self.Parent)
	local k = ui_scale(self.Parent)
	local function pixels(u)
		return Vector2.new(u.X.Scale * within.X + u.X.Offset * k, u.Y.Scale * within.Y + u.Y.Offset * k)
	end
	local cell, gap = pixels(self.CellSize), pixels(self.CellPadding)
	local down = self.FillDirection == Enum.FillDirection.Vertical
	local span, size, space = within.X, cell.X, gap.X
	if down then
		span, size, space = within.Y, cell.Y, gap.Y
	end
	local n = #in_layout(self)
	local line = math.max(math.floor((span + space) / math.max(size + space, 1) + 1e-3), 1)
	if self.FillDirectionMaxCells > 0 then
		line = math.min(line, self.FillDirectionMaxCells)
	end
	local lines = math.ceil(n / line)
	line = math.min(line, n)
	return cell, gap, down and Vector2.new(lines, line) or Vector2.new(line, lines)
end

local function grid_size(self)
	if not self.Parent then
		return Vector2.zero
	end
	local cell, gap, count = grid_cells(self)
	return Vector2.new(
		math.max(count.X * (cell.X + gap.X) - gap.X, 0),
		math.max(count.Y * (cell.Y + gap.Y) - gap.Y, 0)
	)
end

local function content_size(self)
	local parent = self.Parent
	if not parent then
		return Vector2.zero
	end
	local down = self.FillDirection ~= Enum.FillDirection.Horizontal
	local list = in_layout(self)
	local within = inner_size(parent)
	local gap, held = 0, false
	if self.ClassName == "UITableLayout" then
		held = true
		down = self.MajorAxis ~= Enum.TableMajorAxis.ColumnMajor
		local pad = down and self.Padding.Y or self.Padding.X
		gap = pad.Scale * (down and within.Y or within.X) + pad.Offset * ui_scale(parent)
	else
		gap = self.Padding.Scale * (down and within.Y or within.X) + self.Padding.Offset * ui_scale(parent)
		held = self.HorizontalFlex ~= Enum.UIFlexAlignment.None
			or self.VerticalFlex ~= Enum.UIFlexAlignment.None
			or self.ItemLineAlignment ~= Enum.ItemLineAlignment.Automatic
	end
	local room = math.huge
	if self.Wraps then
		room = down and within.Y or within.X
		if self.SortOrder == Enum.SortOrder.Name then
			table.sort(list, function(a, b)
				return a.Name < b.Name
			end)
		else
			local place = {}
			for i, child in list do
				place[child] = i
			end
			table.sort(list, function(a, b)
				if a.LayoutOrder ~= b.LayoutOrder then
					return a.LayoutOrder < b.LayoutOrder
				end
				return place[a] < place[b]
			end)
		end
	end
	local longest, total, long, wide, count = 0, 0, 0, 0, 0
	for _, child in list do
		local size = real_size(child, held or child:FindFirstChildOfClass("UIFlexItem") ~= nil)
		local along, across = size.X, size.Y
		if down then
			along, across = across, along
		end
		if count > 0 and long + gap + along > room + 0.01 then
			longest = math.max(longest, long)
			total += wide + gap
			long, wide, count = 0, 0, 0
		end
		long += along + (count > 0 and gap or 0)
		wide = math.max(wide, across)
		count += 1
	end
	longest = math.max(longest, long)
	total += wide
	return down and Vector2.new(total, longest) or Vector2.new(longest, total)
end
add(props, "UIListLayout", layout)
add(props, "UIGridLayout", layout)
add(getters, "UIListLayout", { AbsoluteContentSize = content_size })
add(getters, "UIGridLayout", {
	AbsoluteContentSize = grid_size,
	AbsoluteCellSize = function(self)
		return self.Parent and (grid_cells(self)) or Vector2.zero
	end,
	AbsoluteCellCount = function(self)
		return self.Parent and select(3, grid_cells(self)) or Vector2.zero
	end,
})
add(props, "UITableLayout", {
	Padding = UDim2.new(),
	FillEmptySpaceColumns = false,
	FillEmptySpaceRows = false,
	MajorAxis = "TableMajorAxis.RowMajor",
})
-- A scrolling frame's canvas in pixels: its CanvasSize, grown to hold what's
-- in it along the axes AutomaticCanvasSize names, and never smaller than
-- the frame (as the renderer draws it).
local function scroll_canvas(self)
	local frame = real_size(self)
	local k = ui_scale(self)
	local canvas = self.CanvasSize
	local w = canvas.X.Scale * frame.X + canvas.X.Offset * k
	local h = canvas.Y.Scale * frame.Y + canvas.Y.Offset * k
	local auto = self.AutomaticCanvasSize
	if auto ~= Enum.AutomaticSize.None then
		local layout = self:FindFirstChildOfClass("UIListLayout") or self:FindFirstChildOfClass("UIGridLayout")
		local within, pads = inner_size(self)
		local extent = layout and layout.AbsoluteContentSize or Vector2.zero
		if not layout then
			for _, child in self:GetChildren() do
				if child:IsA("GuiObject") and child.Visible then
					local size, at, anchor = real_size(child), child.Position, child.AnchorPoint
					extent = Vector2.new(
						math.max(extent.X, at.X.Scale * within.X + at.X.Offset * k + size.X * (1 - anchor.X)),
						math.max(extent.Y, at.Y.Scale * within.Y + at.Y.Offset * k + size.Y * (1 - anchor.Y))
					)
				end
			end
		end
		extent += pads
		if auto ~= Enum.AutomaticSize.Y then
			w = math.max(w, extent.X)
		end
		if auto ~= Enum.AutomaticSize.X then
			h = math.max(h, extent.Y)
		end
	end
	return Vector2.new(math.max(w, frame.X), math.max(h, frame.Y)), frame, k
end
add(getters, "ScrollingFrame", {
	AbsoluteCanvasSize = function(self)
		return (scroll_canvas(self))
	end,
	AbsoluteWindowSize = function(self)
		local canvas, frame, k = scroll_canvas(self)
		if not self.ScrollingEnabled then
			return frame
		end
		local bar, way = self.ScrollBarThickness * k, self.ScrollingDirection
		local upright = canvas.Y > frame.Y + 0.5 and way ~= Enum.ScrollingDirection.X
		local sideways = canvas.X > frame.X + 0.5 and way ~= Enum.ScrollingDirection.Y
		return Vector2.new(
			math.max(frame.X - (upright and bar or 0), 0),
			math.max(frame.Y - (sideways and bar or 0), 0)
		)
	end,
})
add(methods, "UIListLayout", { ApplyLayout = function() end })
add(methods, "UIGridLayout", { ApplyLayout = function() end })

-- Things in the world --------------------------------------------------------

add(props, "ProximityPrompt", {
	RequiresLineOfSight = true,
	Style = "ProximityPromptStyle.Default",
	Exclusivity = "ProximityPromptExclusivity.OnePerButton",
	ClickablePrompt = true,
	AutoLocalize = true,
	UIOffset = Vector2.zero,
	GamepadKeyCode = "KeyCode.ButtonX",
	RootLocalizationTable = NIL,
})
add(methods, "ProximityPrompt", {
	InputHoldBegin = function() end,
	InputHoldEnd = function() end,
})
plain_signals("ProximityPrompt", { "PromptShown", "PromptHidden", "PromptButtonHoldBegan", "PromptButtonHoldEnded" })
add(props, "ClickDetector", { CursorIcon = "" })
for _, class in { "ImageLabel", "ImageButton" } do
	add(getters, class, {
		SliceCenter = function(_, s)
			return s.values.SliceCenter or Rect.new(0, 0, 0, 0)
		end,
		TileSize = function(_, s)
			return s.values.TileSize or UDim2.fromScale(1, 1)
		end,
	})
end
plain_signals("ClickDetector", { "MouseHoverEnter", "MouseHoverLeave", "RightMouseClick" })
add(props, "Tool", {
	RequiresHandle = true,
	ToolTip = "",
	CanBeDropped = true,
	ManualActivationOnly = false,
	Grip = CFrame.new(),
	GripPos = Vector3.zero,
	GripForward = Vector3.new(0, 0, -1),
	GripRight = Vector3.new(1, 0, 0),
	GripUp = Vector3.new(0, 1, 0),
	TextureId = "",
})
add(props, "SpawnLocation", { Duration = 10, AllowTeamChangeOnTouch = false })
add(props, "Light", { Shadows = false })
add(props, "SurfaceLight", {
	Brightness = 1,
	Color = Color3.new(1, 1, 1),
	Range = 16,
	Angle = 90,
	Face = "NormalId.Front",
	Enabled = true,
})
add(props, "Sound", {
	TimePosition = 0,
	RollOffMaxDistance = 10000,
	RollOffMinDistance = 10,
	RollOffMode = "RollOffMode.Inverse",
	SoundGroup = NIL,
	PlayOnRemove = false,
	PlaybackRegionsEnabled = false,
})
add(setters, "Sound", {
	SoundGroup = function(self, v, s)
		s.values.SoundGroup = v
		L.set_sound_group(self, v)
	end,
	TimePosition = function(self, v)
		local t = math.max(tonumber(v) or 0, 0)
		L.keep(self, "TimePosition", t)
		L.keep(self, "playlibre.seek", t)
		L.keep(self, "playlibre.sound_from", t)
	end,
})
add(getters, "Sound", {
	TimeLength = function(_, s)
		return stored(s, "TimeLength", 0)
	end,
	IsLoaded = function(self)
		return L.sound_loaded(self)
	end,
	IsPlaying = function(self)
		return self.Playing
	end,
	IsPaused = function(self)
		return not self.Playing
	end,
	PlaybackLoudness = function()
		return 0
	end,
})
plain_signals("Sound", { "Loaded", "Played", "Paused", "Resumed", "Stopped", "DidLoop" })

do
-- Audio objects and wires -----------------------------------------------------

local CHANNELS = {
	Mono = { "Center" },
	Stereo = { "Left", "Right" },
	Quad = { "Left", "Right", "BackLeft", "BackRight" },
	Surround_5 = { "Left", "Right", "Center", "SurroundLeft", "SurroundRight" },
	Surround_5_1 = { "Left", "Right", "Center", "LowFrequency", "SurroundLeft", "SurroundRight" },
	Surround_7_1 = {
		"Left", "Right", "Center", "LowFrequency", "SurroundLeft", "SurroundRight", "BackLeft", "BackRight",
	},
	Surround_7_1_4 = {
		"Left", "Right", "Center", "LowFrequency", "SurroundLeft", "SurroundRight", "BackLeft", "BackRight",
		"TopFrontLeft", "TopFrontRight", "TopBackLeft", "TopBackRight",
	},
}

local function channels_of(self)
	local ok, layout = pcall(function()
		return self.Layout
	end)
	local name = ok and layout and (typeof(layout) == "EnumItem" and layout.Name or tostring(layout)) or "Stereo"
	name = string.match(name, "([%w_]+)$") or name
	return table.clone(CHANNELS[name] or CHANNELS.Stereo)
end

local SOURCES = { "AudioPlayer", "AudioTextToSpeech", "AudioDeviceInput", "AudioListener" }
local SINKS = { "AudioEmitter", "AudioDeviceOutput", "AudioAnalyzer", "AudioRecorder", "AudioSpeechToText" }
local EFFECTS = {
	"AudioChorus", "AudioDistortion", "AudioEcho", "AudioEqualizer", "AudioFader", "AudioFilter", "AudioFlanger",
	"AudioLimiter", "AudioPitchShifter", "AudioReverb", "AudioTremolo",
}
local AUDIO = {}

local function pins(self)
	local class = self.ClassName
	if class == "AudioChannelMixer" then
		return channels_of(self), { "Output" }
	elseif class == "AudioChannelSplitter" then
		return { "Input" }, channels_of(self)
	elseif class == "AudioCompressor" then
		return { "Input", "Sidechain" }, { "Output" }
	elseif table.find(SOURCES, class) then
		return {}, { "Output" }
	elseif table.find(SINKS, class) then
		return { "Input" }, {}
	end
	return { "Input" }, { "Output" }
end

local known_wires = setmetatable({}, { __mode = "k" })

local function all_wires()
	local out = {}
	for w in pairs(known_wires) do
		out[w] = true
	end
	for _, d in ipairs(game:GetDescendants()) do
		if d.ClassName == "Wire" then
			out[d] = true
		end
	end
	return out
end

local function wire_connected(w)
	local from, to = w.SourceInstance, w.TargetInstance
	if not from or not to or not AUDIO[from.ClassName] or not AUDIO[to.ClassName] then
		return false
	end
	local _, outs = pins(from)
	local ins = pins(to)
	return table.find(outs, w.SourceName) ~= nil and table.find(ins, w.TargetName) ~= nil
end

local function connected_wires(self, pin)
	local out = {}
	for w in pairs(all_wires()) do
		if (w.SourceInstance == self and w.SourceName == pin) or (w.TargetInstance == self and w.TargetName == pin) then
			table.insert(out, w)
		end
	end
	return out
end

-- The instances wired into `self`'s inputs.
local function upstream(self)
	local out = {}
	for w in pairs(all_wires()) do
		if w.TargetInstance == self and w.SourceInstance and wire_connected(w) then
			table.insert(out, w.SourceInstance)
		end
	end
	return out
end

local function wiring_changed(obj, connected, pin, wire, other)
	if obj and AUDIO[obj.ClassName] then
		obj.WiringChanged:Fire(connected, pin, wire, other)
	end
end

local function rewire(key)
	return function(self, v, s)
		local before = wire_connected(self)
		local src, dst, sn, tn = self.SourceInstance, self.TargetInstance, self.SourceName, self.TargetName
		s.values[key] = v == nil and NIL or v
		L.keep(self, "playlibre." .. key, v)
		known_wires[self] = true
		local after = wire_connected(self)
		local moved = src ~= self.SourceInstance
			or dst ~= self.TargetInstance
			or sn ~= self.SourceName
			or tn ~= self.TargetName
		if before and (moved or not after) then
			wiring_changed(src, false, sn, self, dst)
			wiring_changed(dst, false, tn, self, src)
			before = false
		end
		if after and not before then
			wiring_changed(self.SourceInstance, true, self.SourceName, self, self.TargetInstance)
			wiring_changed(self.TargetInstance, true, self.TargetName, self, self.SourceInstance)
		end
	end
end

add(setters, "Wire", {
	SourceInstance = rewire("SourceInstance"),
	TargetInstance = rewire("TargetInstance"),
	SourceName = rewire("SourceName"),
	TargetName = rewire("TargetName"),
})
add(getters, "Wire", {
	Connected = function(self)
		return wire_connected(self)
	end,
})

local audio_methods = {
	GetInputPins = function(self)
		return (pins(self))
	end,
	GetOutputPins = function(self)
		local _, outs = pins(self)
		return outs
	end,
	GetConnectedWires = function(self, pin)
		return connected_wires(self, pin)
	end,
}

for _, list in ipairs({ SOURCES, SINKS, EFFECTS, { "AudioChannelMixer", "AudioChannelSplitter", "AudioCompressor", "AudioGate" } }) do
	for _, class in ipairs(list) do
		AUDIO[class] = true
		add(methods, class, audio_methods)
		plain_signals(class, { "WiringChanged" })
	end
end

do
	-- Players ---------------------------------------------------------------------

	local function play_time(self, s)
		local from = s.values.__from or 0
		if not s.values.__playing then
			return from
		end
		local t = from + (time() - s.values.__at) * math.max(self.PlaybackSpeed, 0)
		local len = tonumber(self.TimeLength) or 0
		if len > 0 then
			if self.Looping then
				local lr = s.values.LoopRegion
				local a, b = 0, len
				if typeof(lr) == "NumberRange" and lr.Max > lr.Min then
					a, b = math.clamp(lr.Min, 0, len), math.clamp(lr.Max, 0, len)
				end
				if t > b and b > a then
					t = a + (t - a) % (b - a)
				end
			else
				t = math.min(t, len)
			end
		end
		return t
	end

	local function region_end(self, s)
		local len = tonumber(self.TimeLength) or 0
		if len <= 0 then
			return 0
		end
		local pr = s.values.PlaybackRegion
		if typeof(pr) == "NumberRange" and pr.Max > pr.Min then
			return math.min(pr.Max, len)
		end
		return len
	end

	local function audio_finish(self, s)
		s.values.__playing = false
		s.values.__from = 0
		s.values.__gen = (s.values.__gen or 0) + 1
		L.keep(self, "playlibre.playing", false)
		L.fire_changed(s.key_id, "IsPlaying")
		self.Ended:Fire()
	end

	local function audio_watch(self, s)
		local gen = s.values.__gen
		task.spawn(function()
			while s.values.__gen == gen and s.values.__playing do
				local len = region_end(self, s)
				if len <= 0 then
					task.wait(0.25)
				else
					local speed = math.max(self.PlaybackSpeed, 0.01)
					local t = s.values.__from + (time() - s.values.__at) * speed
					if t >= len then
						if self.Looping then
							local lr = s.values.LoopRegion
							local a = typeof(lr) == "NumberRange" and lr.Max > lr.Min and lr.Min or 0
							s.values.__from = a
							s.values.__at = time()
							self.Looped:Fire()
						else
							audio_finish(self, s)
							return
						end
					else
						task.wait((len - t) / speed)
					end
				end
			end
		end)
	end

	local function audio_start(self, s)
		if s.values.__playing then
			return
		end
		local from = s.values.__from or 0
		local len = region_end(self, s)
		if len > 0 and from >= len then
			from = 0
		end
		local pr = s.values.PlaybackRegion
		if typeof(pr) == "NumberRange" and pr.Max > pr.Min and from < pr.Min then
			from = pr.Min
		end
		s.values.__from = from
		s.values.__at = time()
		s.values.__playing = true
		s.values.__gen = (s.values.__gen or 0) + 1
		L.keep(self, "playlibre.from", from)
		L.keep(self, "playlibre.playing", true)
		L.restart_sound(self)
		L.fire_changed(s.key_id, "IsPlaying")
		audio_watch(self, s)
	end

	local function audio_stop(self, s)
		if not s.values.__playing then
			if s.values.__playing == nil then
				s.values.__playing = false
				L.keep(self, "playlibre.playing", false)
			end
			return
		end
		s.values.__from = play_time(self, s)
		s.values.__playing = false
		s.values.__gen = (s.values.__gen or 0) + 1
		L.keep(self, "playlibre.playing", false)
		L.fire_changed(s.key_id, "IsPlaying")
	end

	local function is_playing(self, s)
		if s.values.__playing == nil then
			local auto = self.AutoPlay and self:IsDescendantOf(game)
			if auto then
				s.values.__from = 0
				s.values.__at = time()
				s.values.__playing = true
				s.values.__gen = 1
				audio_watch(self, s)
			end
			return auto
		end
		return s.values.__playing
	end

	local player_members = {
		IsPlaying = function(self, s)
			return is_playing(self, s)
		end,
		IsReady = function(self)
			return (self.Asset or "") ~= ""
		end,
		TimePosition = function(self, s)
			is_playing(self, s)
			return play_time(self, s)
		end,
	}
	add(getters, "AudioPlayer", player_members)
	add(setters, "AudioPlayer", {
		TimePosition = function(self, v, s)
			s.values.__from = math.max(tonumber(v) or 0, 0)
			s.values.__at = time()
			s.values.__gen = (s.values.__gen or 0) + 1
			L.keep(self, "playlibre.from", s.values.__from)
			if s.values.__playing then
				L.restart_sound(self)
				audio_watch(self, s)
			end
		end,
		IsPlaying = function(self, v, s)
			if v then
				audio_start(self, s)
			else
				audio_stop(self, s)
			end
		end,
	})
	local function at_time(fn)
		return function(self, at, ...)
			local s = CURRENT
			if type(at) == "number" and at > time() then
				task.delay(at - time(), fn, self, s)
			else
				fn(self, s)
			end
			return nil
		end
	end
	add(methods, "AudioPlayer", {
		Play = at_time(function(self, s)
			is_playing(self, s)
			audio_start(self, s)
		end),
		Stop = at_time(function(self, s)
			is_playing(self, s)
			audio_stop(self, s)
		end),
		Cancel = function()
			return false
		end,
		GetWaveformAsync = function(_, _, samples)
			local out = table.create(math.max(math.floor(tonumber(samples) or 0), 0), 0)
			return out
		end,
	})
	plain_signals("AudioPlayer", { "Ended", "Looped" })

	-- The engine heard a player reach its end.
	function L.audio_ended(self)
		local s = slot(L.key_of(self))
		if s.values.__playing and not self.Looping then
			audio_finish(self, s)
		end
	end

	-- Speech: no voice to speak with, so it plays for as long as reading the text would take.
	local function speech_length(self)
		local speed = math.max(tonumber(self.Speed) or 1, 0.1)
		return #tostring(self.Text) * 0.06 / speed
	end
	add(getters, "AudioTextToSpeech", {
		IsPlaying = function(_, s)
			return s.values.__playing == true
		end,
		IsLoaded = function(_, s)
			return s.values.__loaded == true
		end,
		TimeLength = function(self, s)
			return s.values.__loaded and speech_length(self) or 0
		end,
		TimePosition = function(self, s)
			local from = s.values.__from or 0
			if not s.values.__playing then
				return from
			end
			return math.min(from + (time() - s.values.__at) * math.max(self.PlaybackSpeed, 0), speech_length(self))
		end,
	})
	add(setters, "AudioTextToSpeech", {
		TimePosition = function(_, v, s)
			s.values.__from = math.max(tonumber(v) or 0, 0)
			s.values.__at = time()
		end,
	})
	add(methods, "AudioTextToSpeech", {
		LoadAsync = function()
			local s = CURRENT
			s.values.__loaded = true
			return Enum.AssetFetchStatus.Success
		end,
		Unload = function()
			local s = CURRENT
			s.values.__loaded = false
			s.values.__playing = false
			s.values.__gen = (s.values.__gen or 0) + 1
		end,
		Pause = function(self)
			local s = CURRENT
			if s.values.__playing then
				s.values.__from = self.TimePosition
				s.values.__playing = false
				s.values.__gen = (s.values.__gen or 0) + 1
			end
		end,
		Play = function(self)
			local s = CURRENT
			if s.values.__playing then
				return
			end
			s.values.__loaded = true
			local len = speech_length(self)
			if (s.values.__from or 0) >= len then
				s.values.__from = 0
			end
			s.values.__at = time()
			s.values.__playing = true
			s.values.__gen = (s.values.__gen or 0) + 1
			local gen = s.values.__gen
			task.spawn(function()
				while s.values.__gen == gen and s.values.__playing do
					local speed = math.max(self.PlaybackSpeed, 0.01)
					local t = s.values.__from + (time() - s.values.__at) * speed
					if t >= len then
						if self.Looping then
							s.values.__from = 0
							s.values.__at = time()
							self.Looped:Fire()
						else
							s.values.__playing = false
							s.values.__from = 0
							self.Ended:Fire()
							return
						end
					else
						task.wait((len - t) / speed)
					end
				end
			end)
		end,
		GetWaveformAsync = function(_, _, samples)
			return table.create(math.max(math.floor(tonumber(samples) or 0), 0), 0)
		end,
	})
	plain_signals("AudioTextToSpeech", { "Ended", "Looped" })
end

-- Emitters and listeners ------------------------------------------------------

local function curve_text(curve)
	local keys = {}
	for k, v in pairs(curve) do
		if type(k) == "number" and type(v) == "number" then
			table.insert(keys, k)
		end
	end
	table.sort(keys)
	local parts = {}
	for _, k in ipairs(keys) do
		table.insert(parts, k .. ":" .. curve[k])
	end
	return table.concat(parts, ";"), keys
end

local function curve_at(curve, x, default)
	if not curve or next(curve) == nil then
		return default(x)
	end
	local _, keys = curve_text(curve)
	if #keys == 0 then
		return default(x)
	end
	if x <= keys[1] then
		return curve[keys[1]]
	end
	for i = 2, #keys do
		local a, b = keys[i - 1], keys[i]
		if x <= b then
			local f = (x - a) / (b - a)
			return curve[a] + (curve[b] - curve[a]) * f
		end
	end
	return curve[keys[#keys]]
end

local function inverse(d)
	if d <= 10 then
		return 1
	elseif d >= 10000 then
		return 0
	end
	return 10 / d
end
local function flat()
	return 1
end

local function curve_setter(key, extra)
	return function(self, curve)
		local s = CURRENT
		if type(curve) ~= "table" then
			error("curve must be a table", 2)
		end
		local copy = {}
		for k, v in pairs(curve) do
			if type(k) ~= "number" or type(v) ~= "number" or k < 0 then
				error("curve keys and values must be numbers of at least 0", 2)
			end
			copy[k] = math.clamp(v, 0, 1)
		end
		s.values[key] = copy
		L.keep(self, extra, (curve_text(copy)))
	end
end
local function curve_getter(key)
	return function()
		return table.clone(CURRENT.values[key] or {})
	end
end

local function place_of(self)
	local at = self.PositionInstance or self.Parent
	if not at then
		return nil
	end
	if at:IsA("BasePart") or at:IsA("Camera") then
		return at.CFrame
	elseif at:IsA("Attachment") then
		return at.WorldCFrame
	elseif at:IsA("Model") then
		return at:GetPivot()
	end
	return nil
end

local function facing(cf, toward)
	local d = toward - cf.Position
	if d.Magnitude < 1e-6 then
		return 0
	end
	local dot = math.clamp(cf.LookVector:Dot(d.Unit), -1, 1)
	return math.deg(math.acos(dot))
end

local function audibility(emitter, listener)
	if emitter.AudioInteractionGroup ~= listener.AudioInteractionGroup then
		return 0
	end
	local e, l = place_of(emitter), place_of(listener)
	if not e or not l then
		return 0
	end
	local es, ls = slot(L.key_of(emitter)), slot(L.key_of(listener))
	local d = (e.Position - l.Position).Magnitude
	local v = curve_at(es.values.__distance, d, inverse) * curve_at(ls.values.__distance, d, flat)
	v *= curve_at(es.values.__angle, facing(e, l.Position), flat)
	v *= curve_at(ls.values.__angle, facing(l, e.Position), flat)
	return math.clamp(v, 0, 1)
end

local function all_of(class)
	local out = {}
	for _, d in ipairs(game:GetDescendants()) do
		if d.ClassName == class then
			table.insert(out, d)
		end
	end
	return out
end

local placed_members = {
	SetDistanceAttenuation = curve_setter("__distance", "playlibre.distance"),
	GetDistanceAttenuation = curve_getter("__distance"),
	SetAngleAttenuation = curve_setter("__angle", "playlibre.angle"),
	GetAngleAttenuation = curve_getter("__angle"),
}
add(methods, "AudioEmitter", placed_members)
add(methods, "AudioListener", placed_members)
add(methods, "AudioEmitter", {
	GetAudibilityFor = function(self, listener)
		return audibility(self, listener)
	end,
	GetInteractingListeners = function(self)
		local out = {}
		for _, l in ipairs(all_of("AudioListener")) do
			if l.AudioInteractionGroup == self.AudioInteractionGroup then
				table.insert(out, l)
			end
		end
		return out
	end,
})
add(methods, "AudioListener", {
	GetAudibilityFor = function(self, emitter)
		return audibility(emitter, self)
	end,
	GetInteractingEmitters = function(self)
		local out = {}
		for _, e in ipairs(all_of("AudioEmitter")) do
			if e.AudioInteractionGroup == self.AudioInteractionGroup then
				table.insert(out, e)
			end
		end
		return out
	end,
})
for _, class in ipairs({ "AudioEmitter", "AudioListener" }) do
	add(setters, class, {
		PositionInstance = function(self, v, s)
			s.values.PositionInstance = v == nil and NIL or v
			L.keep(self, "playlibre.PositionInstance", v)
		end,
	})
end
add(setters, "AudioDeviceOutput", {
	Player = function(self, v, s)
		s.values.Player = v == nil and NIL or v
		L.keep(self, "playlibre.Player", v)
	end,
})

do
	-- Effects and analysis --------------------------------------------------------

	local function db(x)
		return 20 * math.log10(math.max(x, 1e-9))
	end

	-- The filter's gain in decibels at `f` hertz, from its biquad's response.
	local function filter_gain(self, f)
		if self.Bypass then
			return 0
		end
		local kind = self.FilterType
		kind = string.match(tostring(kind), "([%w_]+)$") or ""
		local sr = 48000
		local f0 = math.clamp(self.Frequency, 1, sr / 2 - 1)
		local q = math.max(self.Q, 0.01)
		local gain = self.Gain
		local A = 10 ^ (gain / 40)
		local w0 = 2 * math.pi * f0 / sr
		local cw, sw = math.cos(w0), math.sin(w0)
		local alpha = sw / (2 * q)
		local b0, b1, b2, a0, a1, a2
		local stages = 1
		local slope = tonumber(string.match(kind, "(%d+)dB"))
		if slope then
			stages = math.max(slope // 12, 1)
		end
		if string.find(kind, "^Lowpass") then
			b0, b1, b2 = (1 - cw) / 2, 1 - cw, (1 - cw) / 2
			a0, a1, a2 = 1 + alpha, -2 * cw, 1 - alpha
		elseif string.find(kind, "^Highpass") then
			b0, b1, b2 = (1 + cw) / 2, -(1 + cw), (1 + cw) / 2
			a0, a1, a2 = 1 + alpha, -2 * cw, 1 - alpha
		elseif kind == "Bandpass" then
			b0, b1, b2 = alpha, 0, -alpha
			a0, a1, a2 = 1 + alpha, -2 * cw, 1 - alpha
		elseif kind == "Notch" then
			b0, b1, b2 = 1, -2 * cw, 1
			a0, a1, a2 = 1 + alpha, -2 * cw, 1 - alpha
		elseif kind == "LowShelf" or kind == "HighShelf" then
			local sa = 2 * math.sqrt(A) * alpha
			local s = kind == "LowShelf" and 1 or -1
			b0 = A * ((A + 1) - s * (A - 1) * cw + sa)
			b1 = s * 2 * A * ((A - 1) - s * (A + 1) * cw)
			b2 = A * ((A + 1) - s * (A - 1) * cw - sa)
			a0 = (A + 1) + s * (A - 1) * cw + sa
			a1 = -s * 2 * ((A - 1) + s * (A + 1) * cw)
			a2 = (A + 1) + s * (A - 1) * cw - sa
		else
			b0, b1, b2 = 1 + alpha * A, -2 * cw, 1 - alpha * A
			a0, a1, a2 = 1 + alpha / A, -2 * cw, 1 - alpha / A
		end
		local w = 2 * math.pi * math.clamp(f, 0, sr / 2) / sr
		local c1, s1, c2, s2 = math.cos(w), math.sin(w), math.cos(2 * w), math.sin(2 * w)
		local nr, ni = b0 + b1 * c1 + b2 * c2, -(b1 * s1 + b2 * s2)
		local dr, di = a0 + a1 * c1 + a2 * c2, -(a1 * s1 + a2 * s2)
		local mag = math.sqrt((nr * nr + ni * ni) / (dr * dr + di * di))
		return db(mag) * stages
	end
	add(setters, "AudioEqualizer", {
		MidRange = function(self, v, s)
			s.values.MidRange = v
			if typeof(v) == "NumberRange" then
				L.keep(self, "playlibre.mid_range", Vector2.new(v.Min, v.Max))
			end
		end,
	})
	add(methods, "AudioFilter", {
		GetGainAt = function(self, f)
			return filter_gain(self, tonumber(f) or 0)
		end,
	})

	-- How loud what reaches `self` is, from 0 to 1: the players playing into it,
	-- through the faders on the way.
	local function level_into(self, seen)
		seen = seen or {}
		if seen[self] then
			return 0
		end
		seen[self] = true
		local total = 0
		for _, from in ipairs(upstream(self)) do
			local class = from.ClassName
			if class == "AudioPlayer" then
				if from.IsPlaying then
					total += from.Volume
				end
			elseif class == "AudioTextToSpeech" then
				if from.IsPlaying then
					total += from.Volume
				end
			elseif class == "AudioListener" then
				for _, e in ipairs(from:GetInteractingEmitters()) do
					total += level_into(e, seen) * audibility(e, from)
				end
			elseif not (class == "AudioFader" or class == "AudioFilter" or class == "AudioEqualizer") or not from.Bypass then
				local v = level_into(from, seen)
				if class == "AudioFader" then
					v *= from.Volume
				end
				total += v
			else
				total += level_into(from, seen)
			end
		end
		return total
	end

	local function rms_of(self)
		return math.clamp(level_into(self) * 0.25, 0, 1)
	end
	add(getters, "AudioAnalyzer", {
		RmsLevel = function(self)
			return rms_of(self)
		end,
		PeakLevel = function(self)
			return math.clamp(rms_of(self) * math.sqrt(2), 0, 1)
		end,
	})
	add(methods, "AudioAnalyzer", {
		GetSpectrum = function(self)
			if not self.SpectrumEnabled then
				return {}
			end
			local size = string.match(tostring(self.WindowSize), "([%w_]+)$")
			size = ({ Small = 256, Medium = 512, Large = 1024 })[size] or tonumber(string.match(size or "", "%d+")) or 512
			local n = size // 2
			local rms = rms_of(self)
			local out = table.create(n, 0)
			if rms > 0 then
				for i = 1, n do
					out[i] = rms / math.sqrt(i)
				end
			end
			return out
		end,
	})

	add(methods, "AudioDeviceInput", {
		GetUserIdAccessList = function()
			return table.clone(CURRENT.values.__access or {})
		end,
		SetUserIdAccessList = function(_, list)
			local copy = {}
			for _, id in ipairs(list or {}) do
				table.insert(copy, tonumber(id))
			end
			CURRENT.values.__access = copy
		end,
	})
	add(getters, "AudioDeviceInput", {
		IsReady = function()
			return true
		end,
	})

	add(methods, "AudioRecorder", {
		CanRecordAsync = function()
			return false
		end,
		RecordAsync = function()
			error("recording isn't available here", 2)
		end,
		Stop = function() end,
		Clear = function() end,
		GetTemporaryContent = function()
			return Content and Content.none or nil
		end,
		GetUnrecordableInstancesAsync = function(self)
			return upstream(self)
		end,
	})
	add(getters, "AudioRecorder", {
		IsRecording = function()
			return false
		end,
	})
	end

	add(props, "Lighting", {
		OutdoorAmbient = Color3.fromRGB(128, 128, 128),
		GlobalShadows = true,
		ShadowSoftness = 0.2,
		EnvironmentDiffuseScale = 0,
		EnvironmentSpecularScale = 0,
		ExposureCompensation = 0,
		GeographicLatitude = 0,
		ColorShift_Top = Color3.new(0, 0, 0),
		ColorShift_Bottom = Color3.new(0, 0, 0),
		Technology = "Technology.ShadowMap",
		LightingStyle = NIL,
		PrioritizeLightingQuality = true,
	})
	-- The time of day as "hh:mm:ss" text: another way to read and set ClockTime.
	add(getters, "Lighting", {
		TimeOfDay = function(self)
			local seconds = math.floor((self.ClockTime or 14) % 24 * 3600 + 0.5) % 86400
			return string.format("%02d:%02d:%02d", seconds // 3600, seconds // 60 % 60, seconds % 60)
		end,
	})
	add(setters, "Lighting", {
		TimeOfDay = function(self, v)
			local h, m, sec = string.match(tostring(v), "^%s*(%-?%d+):?(%d*):?(%d*)")
			if not h then
				return
			end
			local hours = tonumber(h) + (tonumber(m) or 0) / 60 + (tonumber(sec) or 0) / 3600
			self.ClockTime = hours % 24
		end,
	})
	add(methods, "Lighting", {
		GetSunDirection = function(self)
			local hours = (self.ClockTime or 14) - 6
			local a = hours / 12 * math.pi
			return Vector3.new(math.cos(a), math.sin(a), 0.2).Unit
		end,
		GetMoonDirection = function(self)
			return -self:GetSunDirection()
		end,
		GetMoonPhase = function()
			return 0.75
		end,
	})
	plain_signals("Lighting", { "LightingChanged" })
	add(props, "Camera", {
		Focus = CFrame.new(),
		NearPlaneZ = -0.1,
		HeadLocked = true,
		HeadScale = 1,
		VRTiltAndRollEnabled = false,
	})
	local function fov_scale(camera, diagonal)
		local size = camera.ViewportSize
		local aspect = size.X / math.max(size.Y, 1)
		return if diagonal then math.sqrt(1 + aspect * aspect) else math.max(1, aspect)
	end
	local function wider_fov(camera, diagonal)
		local half = math.tan(math.rad(camera.FieldOfView) / 2) * fov_scale(camera, diagonal)
		return math.deg(math.atan(half)) * 2
	end
	local function set_wider_fov(camera, v, diagonal)
		local half = math.tan(math.rad(math.clamp(tonumber(v) or 70, 1, 179)) / 2) / fov_scale(camera, diagonal)
		camera.FieldOfView = math.deg(math.atan(half)) * 2
	end
	add(getters, "Camera", {
		DiagonalFieldOfView = function(self)
			return wider_fov(self, true)
		end,
		MaxAxisFieldOfView = function(self)
			return wider_fov(self, false)
		end,
	})
	add(setters, "Camera", {
		DiagonalFieldOfView = function(self, v)
			set_wider_fov(self, v, true)
		end,
		MaxAxisFieldOfView = function(self, v)
			set_wider_fov(self, v, false)
		end,
	})
	add(methods, "Camera", {
		ViewportPointToRay = function(self, x, y, depth)
			return screen_ray(self, x, y, depth)
		end,
		ScreenPointToRay = function(self, x, y, depth)
			return screen_ray(self, x, y + GUI_INSET, depth)
		end,
		GetRenderCFrame = function(self)
			return self.CFrame
		end,
		Interpolate = function(self, cf, focus, duration)
			local s = CURRENT
			local tween = service("TweenService"):Create(self, TweenInfo.new(duration or 1), { CFrame = cf, Focus = focus })
			tween.Completed:Connect(function(status)
				if status == Enum.PlaybackState.Completed and s.signals.InterpolationFinished then
					s.signals.InterpolationFinished:Fire()
				end
			end)
			tween:Play()
		end,
		GetLargestCutoffDistance = function()
			return 0
		end,
	})
	plain_signals("Camera", { "InterpolationFinished" })

	-- Joints: the turn a motor's animation adds.
	add(props, "Motor6D", { Transform = CFrame.new(), CurrentAngle = 0 })
	add(setters, "Motor6D", {
		-- The animated offset between C0 and C1: playlibre's joints use it too.
		Transform = function(self, v, s)
			s.values.Transform = v
			local p = v.Position
			local rx, ry, rz = v:ToOrientation()
			L.set_joint_transform(self, p.X, p.Y, p.Z, math.deg(rx), math.deg(ry), math.deg(rz))
		end,
	})
	add(props, "JointInstance", { Active = true })

	add(props, "Bone", { Transform = CFrame.new() })
	add(setters, "Bone", {
		Transform = function(self, v, s)
			s.values.Transform = v
			local p = v.Position
			local rx, ry, rz = v:ToOrientation()
			L.set_joint_transform(self, p.X, p.Y, p.Z, math.deg(rx), math.deg(ry), math.deg(rz))
		end,
	})
	add(getters, "Bone", {
		TransformedCFrame = function(self, s)
			return self.CFrame * stored(s, "Transform", CFrame.new())
		end,
	})
end

-- Kept-for-scripts classes ---------------------------------------------------

add(props, "Sky", {
	SkyboxBk = "", SkyboxDn = "", SkyboxFt = "", SkyboxLf = "", SkyboxRt = "", SkyboxUp = "",
	SunTextureId = "", MoonTextureId = "", SkyboxOrientation = Vector3.zero,
})
-- (Atmosphere's Density, Haze and Color are real; these are kept as extras.)
add(props, "Atmosphere", { Offset = 0, Decay = Color3.fromRGB(106, 112, 125), Glare = 0 })
add(props, "PostEffect", { Enabled = true })
add(props, "BlurEffect", { Size = 24 })
add(props, "SunRaysEffect", { Intensity = 0.25, Spread = 1 })
add(props, "DepthOfFieldEffect", { FarIntensity = 0.75, FocusDistance = 0.05, InFocusRadius = 10, NearIntensity = 0.75 })
local strip = {
	Attachment0 = NIL, Attachment1 = NIL, Color = NIL, Enabled = true, LightEmission = 0, LightInfluence = 1,
	Texture = "", TextureLength = 1, TextureMode = "TextureMode.Stretch", TextureSpeed = 1, Transparency = NIL,
	FaceCamera = false, Width0 = 1, Width1 = 1, CurveSize0 = 0, CurveSize1 = 0, Segments = 10, ZOffset = 0,
	Lifetime = 2, MinLength = 0.1, MaxLength = 0, WidthScale = NIL, Brightness = 1,
}
add(props, "Beam", strip)
add(props, "Trail", strip)
add(methods, "Trail", { Clear = function() end })
add(methods, "ParticleEmitter", { Clear = function() end, FastForward = function() end })
-- Things that load first: everything is loaded up front, so these have
-- nothing to wait for.
add(methods, "ReplicatedStorage", {
	RemoveDefaultLoadingScreen = function() end,
	SetDefaultLoadingGuiScreen = function() end,
	IsFinishedReplicating = function()
		return true
	end,
})
plain_signals("ReplicatedStorage", { "FinishedReplicating" })
-- Actors: messages go to the handlers bound for the topic, each in its own
-- thread. SendMessage goes through Rust: the handlers are usually in the
-- Actor's own VM (see lanes.rs), which gets the message at the next serial
-- point, its values copied.
local function bind_to_message(topic, fn)
	local s = CURRENT
	s.topics = s.topics or {}
	s.topics[topic] = s.topics[topic] or {}
	local list = s.topics[topic]
	table.insert(list, fn)
	s.who = s.who or setmetatable({}, { __mode = "k" })
	s.who[fn] = table.pack(task.__who())
	local conn = { Connected = true }
	conn.Disconnect = function()
		conn.Connected = false
		local i = table.find(list, fn)
		if i then
			table.remove(list, i)
		end
	end
	return conn
end
add(methods, "Actor", {
	BindToMessage = function(_, topic, fn)
		return bind_to_message(topic, fn)
	end,
	BindToMessageParallel = function(_, topic, fn)
		return bind_to_message(topic, function(...)
			task.__desynchronize_message()
			return fn(...)
		end)
	end,
	SendMessage = function(self, topic, ...)
		task.__actor_send(self, topic, ...)
	end,
})
function L.actor_hears(key_id, topic)
	local s = store[key_id]
	local list = s and s.topics and s.topics[topic]
	return list ~= nil and #list > 0
end
-- A message for an Actor reached this VM: its handlers here run.
function L.actor_receive(key_id, topic, ...)
	local s = store[key_id]
	local list = s and s.topics and s.topics[topic]
	-- On the reference platform handlers run on the Actor's own core: never held back for the frame.
	for _, fn in ipairs(list and table.clone(list) or {}) do
		local who = s.who and s.who[fn]
		if who then
			task.__parallel_defer(fn, who[1], who[2], ...)
		else
			task.__parallel_defer(fn, nil, nil, ...)
		end
	end
end
-- Makes a handler desynchronize first (`ConnectParallel`).
function L.in_parallel(fn)
	return function(...)
		task.desynchronize()
		return fn(...)
	end
end
-- The Actor a script runs under, if any.
local function get_actor(self)
	local at = self.Parent
	while at ~= nil do
		if at.ClassName == "Actor" then
			return at
		end
		at = at.Parent
	end
	return nil
end
for _, class in { "BaseScript", "Script", "LocalScript", "ModuleScript" } do
	add(methods, class, { GetActor = get_actor })
end
add(methods, "Beam", { SetTextureOffset = function() end })
add(props, "SelectionBox", { SurfaceColor3 = Color3.fromRGB(13, 105, 172), SurfaceTransparency = 1, Transparency = 0 })
add(props, "Constraint", {
	Attachment0 = NIL, Attachment1 = NIL, Enabled = true, Visible = false, Color = NIL,
})
add(props, "AlignOrientation", {
	MaxAngularVelocity = math.huge, Mode = NIL, PrimaryAxisOnly = false, AlignType = "AlignType.AllAxes",
})
add(props, "Torque", { RelativeTo = "ActuatorRelativeTo.Attachment0" })
add(props, "RodConstraint", { LimitsEnabled = false })
local function length_now(self)
	local a, b = self.Attachment0, self.Attachment1
	return a and b and (a.WorldPosition - b.WorldPosition).Magnitude or 0
end
add(getters, "RodConstraint", { CurrentDistance = length_now })
add(getters, "RopeConstraint", { CurrentDistance = length_now })
add(getters, "SpringConstraint", { CurrentLength = length_now })
add(props, "CylindricalConstraint", {
	LimitsEnabled = false, LowerLimit = 0, UpperLimit = 5, AngularActuatorType = NIL, InclinationAngle = 0,
})
add(props, "SpecialMesh", {
	MeshType = "MeshType.Head", MeshId = "", TextureId = "", Offset = Vector3.zero, Scale = Vector3.one,
	VertexColor = Vector3.one,
})
-- The engine draws a head mesh's part as a character's head, sized by the
-- mesh's Scale: it is told both whenever either changes.
local function mesh_look(self, s)
	local v = s.values
	local kept, kept_scale = L.mesh_kept(self)
	local kind, scale, offset = v.MeshType, v.Scale or kept_scale, v.Offset or self.Offset
	local name = typeof(kind) == "EnumItem" and kind.Name or kept or "Head"
	if typeof(scale) ~= "Vector3" then
		scale = Vector3.one
	end
	if typeof(offset) ~= "Vector3" then
		offset = Vector3.zero
	end
	L.set_mesh_look(self, name, scale, offset, tostring(v.MeshId or self.MeshId or ""), tostring(v.TextureId or self.TextureId or ""))
end
add(getters, "SpecialMesh", {
	Scale = function(self, s)
		local _, kept = L.mesh_kept(self)
		return s.values.Scale or kept or Vector3.one
	end,
})
add(setters, "SpecialMesh", {
	MeshType = function(self, v, s)
		if type(v) == "string" then
			local ok, item = pcall(function()
				return Enum.MeshType[v]
			end)
			v = ok and item or v
		end
		s.values.MeshType = v
		mesh_look(self, s)
	end,
	Scale = function(self, v, s)
		s.values.Scale = v
		mesh_look(self, s)
	end,
	Offset = function(self, v, s)
		s.values.Offset = v
		mesh_look(self, s)
	end,
	MeshId = function(self, v, s)
		s.values.MeshId = v
		mesh_look(self, s)
	end,
	TextureId = function(self, v, s)
		s.values.TextureId = v
		mesh_look(self, s)
	end,
})
add(props, "Shirt", { ShirtTemplate = "", Color3 = Color3.new(1, 1, 1) })
add(props, "Pants", { PantsTemplate = "", Color3 = Color3.new(1, 1, 1) })
add(props, "CFrameValue", { Value = CFrame.new() })
add(props, "BrickColorValue", { Value = BrickColor.new("Medium stone grey") })

-- Players and the game -------------------------------------------------------

add(props, "Players", {
	MaxPlayers = 50,
	PreferredPlayers = 50,
	BubbleChat = true,
	ClassicChat = false,
	UseStrafingAnimations = false,
	BanningEnabled = true,
})
local function player_named(name)
	for _, p in ipairs(game:GetService("Players"):GetPlayers()) do
		if p.Name == name then
			return p
		end
	end
end
local function player_with_id(id)
	return game:GetService("Players"):GetPlayerByUserId(id)
end
local function empty_pages()
	local pages = { IsFinished = true }
	function pages.GetCurrentPage()
		return {}
	end
	function pages.AdvanceToNextPageAsync() end
	return pages
end
local function list_pages(items)
	local pages = { IsFinished = true }
	function pages.GetCurrentPage()
		return items
	end
	function pages.AdvanceToNextPageAsync() end
	return pages
end
local function whole(id)
	return type(id) == "number" and string.format("%d", id) or tostring(id)
end
local function user_groups(id)
	if type(id) ~= "number" or id <= 0 then
		return {}
	end
	local _, groups = L.ask_hub("groups:" .. whole(id))
	return type(groups) == "table" and groups or {}
end
local function group_of(id, group)
	for _, g in ipairs(user_groups(id)) do
		if g.Id == group then
			return g
		end
	end
	return nil
end
local function friends_with(a, b)
	if type(a) ~= "number" or type(b) ~= "number" or a == b or a <= 0 or b <= 0 then
		return false
	end
	local lo, hi = math.min(a, b), math.max(a, b)
	local _, yes = L.ask_hub("friend:" .. whole(lo) .. ":" .. whole(hi))
	return yes == true
end
local function friends_here(id)
	local out = {}
	for _, p in ipairs(game:GetService("Players"):GetPlayers()) do
		if p.UserId ~= id and friends_with(id, p.UserId) then
			table.insert(out, p)
		end
	end
	return out
end
local function hub_user(id)
	if type(id) ~= "number" then
		return nil
	end
	local _, user = L.ask_hub("user:" .. whole(id))
	return type(user) == "table" and user or nil
end
local LIMBS = { "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg" }
local function user_colors(user)
	local out = {}
	for _, limb in ipairs(LIMBS) do
		local c = user.colors and user.colors[limb]
		if type(c) == "table" then
			out[limb] = Color3.new(c[1] or 0, c[2] or 0, c[3] or 0)
		end
	end
	return out
end
local function described_from(id)
	local p = player_with_id(id)
	local h = p and p.Character and p.Character:FindFirstChildOfClass("Humanoid")
	if h then
		return h:GetAppliedDescription()
	end
	local user = hub_user(id)
	if not user then
		return nil
	end
	local d = Instance.new("HumanoidDescription")
	for limb, c in pairs(user_colors(user)) do
		pcall(function()
			d[limb .. "Color"] = c
		end)
	end
	return d
end
add(methods, "Players", {
	GetUserIdFromNameAsync = function(_, name)
		local p = player_named(name)
		if p then
			return p.UserId
		end
		local _, user = L.ask_hub("name:" .. tostring(name))
		if type(user) ~= "table" then
			error("no one is called " .. tostring(name), 2)
		end
		return user.user_id
	end,
	GetNameFromUserIdAsync = function(_, id)
		local p = player_with_id(id)
		if p then
			return p.Name
		end
		local user = hub_user(id)
		if not user then
			error("no one has user id " .. tostring(id), 2)
		end
		return user.name
	end,
	GetUserThumbnailAsync = function(_, id, kind)
		if type(id) ~= "number" then
			return "", false
		end
		local shot = kind == Enum.ThumbnailType.AvatarThumbnail and "body" or "head"
		local _, content = L.ask_hub("thumb:" .. whole(id) .. ":" .. shot)
		if type(content) ~= "string" then
			return "", false
		end
		return content, true
	end,
	GetFriendsAsync = function(_, id)
		local out = {}
		for _, p in ipairs(friends_here(id)) do
			table.insert(out, { Id = p.UserId, Username = p.Name, DisplayName = p.DisplayName, IsOnline = true })
		end
		return list_pages(out)
	end,
	GetCharacterAppearanceInfoAsync = function(_, id)
		local user = hub_user(id)
		if not user then
			error("no one has user id " .. tostring(id), 2)
		end
		local body = {}
		for limb, c in pairs(user_colors(user)) do
			body[string.lower(string.sub(limb, 1, 1)) .. string.sub(limb, 2) .. "ColorId"] = BrickColor.new(c).Number
		end
		return {
			bodyColors = body,
			assets = {},
			defaultPantsApplied = false,
			defaultShirtApplied = false,
			playerAvatarType = "R6",
			scales = { height = 1, width = 1, head = 1, depth = 1, proportion = 0, bodyType = 0 },
			emotes = {},
		}
	end,
	GetCharacterAppearanceAsync = function(self, id)
		return self:CreateHumanoidModelFromUserId(id)
	end,
	GetHumanoidDescriptionFromUserId = function(_, id)
		local d = described_from(id)
		if not d then
			error("no one has user id " .. tostring(id), 2)
		end
		return d
	end,
	GetHumanoidDescriptionFromOutfitId = function()
		return nil
	end,
	CreateHumanoidModelFromUserId = function(self, id)
		local p = player_with_id(id)
		local copy = L.copy_character(p and p.Character)
		if copy then
			return L.loose_hats(copy)
		end
		local d = described_from(id)
		return d and self:CreateHumanoidModelFromDescription(d) or Instance.new("Model")
	end,
	CreateHumanoidModelFromDescription = function(_, desc)
		local model = L.copy_character(L.described[desc])
		if not model then
			for _, p in ipairs(game:GetService("Players"):GetPlayers()) do
				model = L.copy_character(p.Character)
				if model then
					break
				end
			end
		end
		if not model then
			return Instance.new("Model")
		end
		local colours = model:FindFirstChildOfClass("BodyColors")
		if colours and desc then
			for _, limb in ipairs({ "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg" }) do
				pcall(function()
					local c = desc[limb .. "Color"]
					if typeof(c) == "Color3" then
						colours[limb .. "Color3"] = c
					end
				end)
			end
		end
		return L.loose_hats(model)
	end,
	BanAsync = function(_, config)
		for _, id in ipairs(config and config.UserIds or {}) do
			local p = player_with_id(id)
			if p then
				p:Kick(config.DisplayReason or "")
			end
		end
	end,
	UnbanAsync = function() end,
	GetBanHistoryAsync = function()
		return empty_pages()
	end,
})
plain_signals("Players", { "PlayerMembershipChanged", "UserSubscriptionStatusChanged" })
add(props, "Player", {
	AccountAge = 0,
	MembershipType = "MembershipType.None",
	FollowUserId = 0,
	CameraMaxZoomDistance = 400,
	CameraMinZoomDistance = 0.5,
	CameraMode = "CameraMode.Classic",
	DevComputerMovementMode = "DevComputerMovementMode.UserChoice",
	DevTouchMovementMode = "DevTouchMovementMode.UserChoice",
	DevCameraOcclusionMode = "DevCameraOcclusionMode.Zoom",
	DevEnableMouseLock = true,
	HealthDisplayDistance = 100,
	NameDisplayDistance = 100,
	AutoJumpEnabled = true,
	LocaleId = "en-us",
	ReplicationFocus = NIL,
	RespawnLocation = NIL,
	GameplayPaused = false,
	CanLoadCharacterAppearance = true,
	CharacterAppearanceId = 0,
	HasVerifiedBadge = false,
	PartyId = "",
})
add(methods, "Player", {
	IsFriendsWith = function(self, id)
		return friends_with(self.UserId, id)
	end,
	GetRankInGroup = function(self, group)
		local g = group_of(self.UserId, group)
		return g and g.Rank or 0
	end,
	GetRoleInGroup = function(self, group)
		local g = group_of(self.UserId, group)
		return g and g.Role or "Guest"
	end,
	IsInGroup = function(self, group)
		return group_of(self.UserId, group) ~= nil
	end,
	GetFriendsOnline = function(self)
		local out = {}
		for _, p in ipairs(friends_here(self.UserId)) do
			table.insert(out, {
				VisitorId = p.UserId,
				UserName = p.Name,
				DisplayName = p.DisplayName,
				IsOnline = true,
				LocationType = 4,
				PlaceId = game.PlaceId,
				GameId = game.JobId,
			})
		end
		return out
	end,
	HasAppearanceLoaded = function(self)
		return L.appearance_loaded(self)
	end,
	ClearCharacterAppearance = function() end,
	RequestStreamAroundAsync = function() end,
	GetJoinData = function(self)
		return L.join_data(self.UserId)
	end,
	GetFriendStatus = function()
		return Enum.FriendStatus.NotFriend
	end,
	SetSuperSafeChat = function() end,
	GetNetworkPing = function()
		return 0
	end,
	DistanceFromCharacter = function(self, point)
		local root = root_part(self.Character)
		return root and (root.Position - point).Magnitude or 0
	end,
	IsVerified = function()
		return false
	end,
})
plain_signals("Player", { "Chatted", "Idled", "CharacterAppearanceLoaded", "OnTeleport" })
add(props, "StarterPlayer", {
	CameraMaxZoomDistance = 400,
	CameraMinZoomDistance = 0.5,
	CameraMode = "CameraMode.Classic",
	DevComputerMovementMode = "DevComputerMovementMode.UserChoice",
	DevTouchMovementMode = "DevTouchMovementMode.UserChoice",
	DevCameraOcclusionMode = "DevCameraOcclusionMode.Zoom",
	EnableMouseLockOption = true,
	AutoJumpEnabled = true,
	LoadCharacterAppearance = true,
	UserEmotesEnabled = true,
	HealthDisplayDistance = 100,
	NameDisplayDistance = 100,
	CharacterUseJumpPower = true,
	CharacterJumpHeight = 7.2,
	CharacterMaxSlopeAngle = 89,
	AllowCustomAnimations = true,
	CharacterBreakJointsOnDeath = true,
})
-- What the starter GUI service keeps, once a script chose which of the
-- reference platform's own on-screen parts to show.
local core_gui = nil
-- Whether scripts left the on-screen part `name`, such as "Chat", on. (Asked
-- several times a frame.)
function L.core_gui_enabled(name)
	if not core_gui then
		return true
	end
	local one = core_gui["coregui:Enum.CoreGuiType." .. name]
	if one ~= nil then
		return one
	end
	return core_gui["coregui:Enum.CoreGuiType.All"] ~= false
end
add(methods, "StarterGui", {
	SetCore = function(_, name, value)
		CURRENT.values["core:" .. tostring(name)] = value
	end,
	GetCore = function(_, name)
		return CURRENT.values["core:" .. tostring(name)]
	end,
	SetCoreGuiEnabled = function(_, kind, enabled)
		local values = CURRENT.values
		core_gui = values
		if kind == Enum.CoreGuiType.All then
			-- All sets every kind at once (later single changes still apply).
			for k in pairs(values) do
				if type(k) == "string" and string.sub(k, 1, 8) == "coregui:" then
					values[k] = nil
				end
			end
		end
		values["coregui:" .. tostring(kind)] = enabled
		L.core_gui_set()
	end,
	GetCoreGuiEnabled = function(_, kind)
		local s = CURRENT
		local all = s.values["coregui:" .. tostring(Enum.CoreGuiType.All)]
		local one = s.values["coregui:" .. tostring(kind)]
		if one ~= nil then
			return one
		end
		return all ~= false
	end,
	RegisterSetCore = function() end,
	RegisterGetCore = function() end,
	GetGuiObjectsAtPosition = function(_, x, y)
		local player = game:GetService("Players").LocalPlayer
		local gui = player and player:FindFirstChildOfClass("PlayerGui")
		return gui and L.gui_at(gui, x, y) or {}
	end,
})
add(props, "StarterGui", { ShowDevelopmentGui = true, ScreenOrientation = NIL, RtlTextSupport = NIL })
add(props, "DataModel", {
	PlaceVersion = 1,
	CreatorId = 0,
	CreatorType = "CreatorType.User",
	GameId = 0,
	PrivateServerId = "",
	PrivateServerOwnerId = 0,
	Genre = NIL,
})
add(methods, "DataModel", {
	FindService = function(self, name)
		local ok, found = pcall(self.GetService, self, name)
		return ok and found or nil
	end,
	GetJobsInfo = function()
		return {}
	end,
	SetPlaceId = function() end,
	SetUniverseId = function() end,
})
plain_signals("DataModel", { "Loaded", "GraphicsQualityChangeRequest" })

------------------------------------------------------------------------------
-- Services that are objects of their own rather than instances
------------------------------------------------------------------------------

add(methods, "RunService", {
	BindToRenderStep = function(self, name, priority, fn)
		if type(name) ~= "string" then
			error("BindToRenderStep expects a name", 2)
		end
		if type(fn) ~= "function" then
			error("BindToRenderStep expects a function", 2)
		end
		if typeof(priority) == "EnumItem" then
			priority = priority.Value
		end
		L.bind_render_step(name, tonumber(priority) or 0, fn)
	end,
	UnbindFromRenderStep = function(_, name)
		if type(name) == "string" then
			L.unbind_render_step(name)
		end
	end,
	IsRunMode = function()
		return false
	end,
	IsEdit = function()
		return false
	end,
	Run = function() end,
	Pause = function() end,
	Stop = function() end,
})
local function mouse()
	local p = game:GetService("Players").LocalPlayer
	return p and p:GetMouse()
end
add(props, "UserInputService", {
	MouseIconEnabled = true,
	MouseIcon = "",
	MouseDeltaSensitivity = 1,
	TouchEnabled = false,
	KeyboardEnabled = true,
	MouseEnabled = true,
	GamepadEnabled = false,
	VREnabled = false,
	AccelerometerEnabled = false,
	GyroscopeEnabled = false,
	ModalEnabled = false,
	OnScreenKeyboardVisible = false,
	OnScreenKeyboardPosition = Vector2.zero,
	OnScreenKeyboardSize = Vector2.zero,
})
add(getters, "UserInputService", {
	PreferredInput = function(self)
		if self.GamepadEnabled and not self.KeyboardEnabled and not self.TouchEnabled then
			return Enum.PreferredInput.Gamepad
		elseif self.TouchEnabled and not self.KeyboardEnabled then
			return Enum.PreferredInput.Touch
		end
		return Enum.PreferredInput.KeyboardAndMouse
	end,
	MouseBehavior = function(_, s)
		return stored(s, "MouseBehavior", Enum.MouseBehavior.Default)
	end,
})
add(setters, "UserInputService", {
	MouseBehavior = function(_, v, s)
		s.values.MouseBehavior = v
	end,
})
add(methods, "UserInputService", {
	GetLastInputType = function()
		return Enum.UserInputType.Keyboard
	end,
	GetMouseDelta = function()
		return Vector2.zero
	end,
	GetKeysPressed = function()
		return {}
	end,
	GetMouseButtonsPressed = function()
		return {}
	end,
	GetFocusedTextBox = function()
		return nil
	end,
	GetStringForKeyCode = function(_, key)
		return key.Name
	end,
	GetImageForKeyCode = function()
		return ""
	end,
	GetDeviceRotation = function()
		return nil, CFrame.new()
	end,
	GetDeviceGravity = function()
		return nil
	end,
	SetNavigationGamepad = function() end,
	IsWindowFocused = function()
		return true
	end,
})
add(signals, "UserInputService", {
	JumpRequest = function(self, sig)
		self.InputBegan:Connect(function(input, typing)
			if not typing and input.KeyCode == Enum.KeyCode.Space then
				sig:Fire()
			end
		end)
	end,
	InputChanged = true,
	TouchStarted = true,
	TouchEnded = true,
	TouchMoved = true,
	TouchTap = true,
	TouchTapInWorld = true,
	TouchLongPress = true,
	TouchPan = true,
	TouchPinch = true,
	TouchRotate = true,
	TouchSwipe = true,
	LastInputTypeChanged = true,
	GamepadConnected = true,
	GamepadDisconnected = true,
	TextBoxFocused = true,
	TextBoxFocusReleased = true,
	WindowFocused = true,
	WindowFocusReleased = true,
	PointerAction = true,
	DeviceAccelerationChanged = true,
	DeviceGravityChanged = true,
	DeviceRotationChanged = true,
})

-- Input actions ----------------------------------------------------------------

local ia = {
	actions = {},
	by_key = {},
	held = {},
	order = 0,
	delta = Vector2.zero,
	wheel = 0,
	axes = {},
	latched = {},
	buttons = {},
	watched = {},
	scripted = {},
	queued = false,
	settling = false,
}
local ZERO = {
	Bool = false,
	Direction1D = 0,
	Direction2D = Vector2.zero,
	Direction3D = Vector3.zero,
	ViewportPosition = Vector2.zero,
}
local MOUSE_KEYS = {
	MouseButton1 = "MouseLeftButton",
	MouseButton2 = "MouseRightButton",
	MouseButton3 = "MouseMiddleButton",
}
local POINTER_KEYS = { MousePosition = true, TouchPosition = true }
local PAD = { "Button", "DPad", "Thumbstick" }
local STICKS = { Thumbstick1 = true, Thumbstick2 = true }
local TRIGGERS = { ButtonL2 = true, ButtonR2 = true }
local DEAD_ZONE = 0.1

local function is_pad_key(k)
	if not k then
		return false
	end
	for _, p in ipairs(PAD) do
		if string.sub(k, 1, #p) == p then
			return true
		end
	end
	return false
end

local function stick(key)
	local v = ia.axes[key] or Vector2.zero
	local m = v.Magnitude
	if m < DEAD_ZONE then
		return Vector2.zero
	end
	return v.Unit * math.min((m - DEAD_ZONE) / (1 - DEAD_ZONE), 1)
end

local function key_name(k)
	local n = k and k.Name
	if n == nil or n == "None" or n == "Unknown" then
		return nil
	end
	return n
end

local function kind_of(action)
	local t = action.Type
	return t and ZERO[t.Name] ~= nil and t.Name or "Bool"
end

local function context_of(action)
	local p = action.Parent
	while p do
		if p.ClassName == "InputContext" then
			return p
		end
		p = p.Parent
	end
	return nil
end

local function bindings_of(action)
	local list = {}
	for _, b in ipairs(action:GetChildren()) do
		if b.ClassName == "InputBinding" then
			table.insert(list, b)
		end
	end
	return list
end

local function magnitude(v)
	if type(v) == "number" then
		return math.abs(v)
	end
	return v.Magnitude
end

local function pointer()
	return game:GetService("UserInputService"):GetMouseLocation()
end

local function watch_button(button)
	if not button or ia.watched[button] then
		return
	end
	ia.watched[button] = true
	button.MouseButton1Down:Connect(function()
		ia.order += 1
		ia.buttons[button] = ia.order
		L.input_actions_update()
	end)
	button.MouseButton1Up:Connect(function()
		ia.buttons[button] = nil
		L.input_actions_update()
	end)
end

local function modifiers_held(b, at, sunk)
	for _, m in ipairs({ key_name(b.PrimaryModifier) or false, key_name(b.SecondaryModifier) or false }) do
		if m then
			local t = not sunk[m] and ia.held[m]
			if not t or t > at then
				return false
			end
		end
	end
	local ui = b.UIModifier
	if ui then
		watch_button(ui)
		local t = ia.buttons[ui]
		if not t or t > at then
			return false
		end
	end
	return true
end

local function binding_value(b, kind, sunk)
	if b.Type and b.Type.Name == "Scriptable" then
		local v = ia.scripted[b]
		if v == nil or v == ZERO[kind] then
			return nil
		end
		return v, 0
	end
	local function down(n)
		return n and not sunk[n] and ia.held[n]
	end
	local key = key_name(b.KeyCode)
	local at = down(key)
	local button = b.UIButton
	if button then
		watch_button(button)
		local t = ia.buttons[button]
		if t and (not at or t < at) then
			at = t
		end
	end
	local v
	if kind == "Bool" and (STICKS[key] or TRIGGERS[key] and ia.axes[key] ~= nil) then
		local amount = STICKS[key] and stick(key).Magnitude or ia.axes[key]
		local release = b.ReleasedThreshold or 0.2
		local press = math.max(b.PressedThreshold or 0.5, release)
		if amount >= press then
			if not ia.latched[b] then
				ia.order += 1
				ia.latched[b] = ia.order
			end
		elseif amount <= release then
			ia.latched[b] = nil
		end
		v, at = ia.latched[b] and true or nil, ia.latched[b]
	elseif kind == "Bool" then
		v = at and true or nil
	elseif kind == "ViewportPosition" then
		if POINTER_KEYS[key] then
			v, at = pointer(), 0
		elseif at then
			v = pointer()
		end
	else
		local scale = b.Scale or 1
		if key == "MouseWheel" then
			v, at = ia.wheel, 0
		elseif key == "MouseDelta" then
			v, at = ia.delta, 0
		elseif POINTER_KEYS[key] then
			v, at = pointer(), 0
		elseif STICKS[key] then
			v, at = stick(key), 0
			local curve = math.clamp(b.ResponseCurve or 1, 1, 10)
			if kind == "Direction2D" and curve ~= 1 and v.Magnitude > 0 then
				v = v.Unit * v.Magnitude ^ curve
			end
		elseif TRIGGERS[key] and ia.axes[key] ~= nil then
			v, at = ia.axes[key], 0
		elseif at then
			v = 1
		end
		if v == nil then
			local x, y, z = 0, 0, 0
			local first
			local function axis(n, sign)
				local t = down(key_name(b[n]))
				if t then
					first = math.min(first or t, t)
					return sign
				end
				return 0
			end
			x = axis("Right", 1) + axis("Left", -1)
			y = axis("Up", 1) + axis("Down", -1)
			if kind == "Direction3D" then
				z = axis("Backward", 1) + axis("Forward", -1)
			end
			if not first then
				return nil
			end
			at = first
			local clamp = b.ClampMagnitudeToOne ~= false
			if kind == "Direction1D" then
				v = y
			elseif kind == "Direction2D" then
				v = Vector2.new(x, y)
				if clamp and v.Magnitude > 1 then
					v = v.Unit
				end
			else
				v = Vector3.new(x, y, z)
				if clamp and v.Magnitude > 1 then
					v = v.Unit
				end
			end
		end
		if kind == "Direction1D" then
			if typeof(v) == "Vector2" then
				v = v.Y
			end
			v = v * scale
		elseif kind == "Direction2D" then
			if type(v) == "number" then
				v = Vector2.new(0, v)
			end
			v = v * scale * (b.Vector2Scale or Vector2.one)
		else
			if type(v) == "number" then
				v = Vector3.new(0, v, 0)
			elseif typeof(v) == "Vector2" then
				v = Vector3.new(v.X, v.Y, 0)
			end
			v = v * scale * (b.Vector3Scale or Vector3.one)
		end
		if v == ZERO[kind] then
			return nil
		end
	end
	if v == nil or not modifiers_held(b, at, sunk) then
		return nil
	end
	return v, at
end

local function hardware(action, kind, sunk)
	local best, size = nil, -1
	for _, b in ipairs(bindings_of(action)) do
		local v = binding_value(b, kind, sunk)
		if v ~= nil then
			if kind == "Bool" then
				return true
			end
			local m = magnitude(v)
			if m > size then
				best, size = v, m
			end
		end
	end
	if best == nil then
		return ZERO[kind]
	end
	return best
end

local function keys_of(action, into)
	for _, b in ipairs(bindings_of(action)) do
		for _, n in ipairs({ "KeyCode", "Up", "Down", "Left", "Right", "Forward", "Backward" }) do
			local k = key_name(b[n])
			if k then
				into[k] = true
			end
		end
	end
end

local function set_state(action, s, kind, value)
	local before = s.ia_state
	if before == nil then
		before = ZERO[kind]
	end
	if value == before then
		return
	end
	s.ia_state = value
	if kind == "Bool" then
		local sig = s.signals[value and "Pressed" or "Released"]
		if sig then
			sig:Fire()
		end
	end
	local sig = s.signals.StateChanged
	if sig then
		sig:Fire(value)
	end
end

local function is_on(action)
	if not action.Enabled or not action:IsDescendantOf(game) then
		return false
	end
	local ctx = context_of(action)
	return ctx == nil or ctx.Enabled
end

local function update()
	ia.queued = false
	local list = {}
	for action, s in pairs(ia.actions) do
		local ctx = context_of(action)
		table.insert(list, { action = action, s = s, ctx = ctx, priority = ctx and ctx.Priority or 0 })
	end
	table.sort(list, function(a, b)
		return a.priority > b.priority
	end)
	local sunk, sinking, level = {}, {}, nil
	for _, e in ipairs(list) do
		if e.priority ~= level then
			for k in pairs(sinking) do
				sunk[k] = true
			end
			table.clear(sinking)
			level = e.priority
		end
		local action, s = e.action, e.s
		local kind = kind_of(action)
		if s.ia_kind ~= kind then
			s.ia_kind, s.ia_hw, s.ia_state = kind, nil, nil
		end
		if is_on(action) then
			local hw = hardware(action, kind, sunk)
			if e.ctx and e.ctx.Sink then
				keys_of(action, sinking)
			end
			if hw ~= s.ia_hw then
				s.ia_hw = hw
				set_state(action, s, kind, hw)
			end
		else
			s.ia_hw = ZERO[kind]
			set_state(action, s, kind, ZERO[kind])
		end
	end
	if not ia.settling and (ia.wheel ~= 0 or ia.delta ~= Vector2.zero) then
		ia.settling = true
		task.delay(0, function()
			ia.settling = false
			ia.wheel, ia.delta = 0, Vector2.zero
			update()
		end)
	end
end
L.input_actions_update = update

local function track(action, s)
	if ia.actions[action] then
		return
	end
	ia.actions[action] = s
	ia.by_key[s.key_id] = action
	local kind = kind_of(action)
	s.ia_kind = kind
	s.ia_hw = is_on(action) and hardware(action, kind, {}) or ZERO[kind]
	s.ia_state = s.ia_hw
	local ctx = context_of(action)
	if ctx then
		for _, d in ipairs(ctx:GetDescendants()) do
			if d.ClassName == "InputAction" and not ia.actions[d] then
				local key = L.key_of(d)
				if key then
					track(d, slot(key))
				end
			end
		end
	end
end

local function queue_update()
	if next(ia.actions) and not ia.queued then
		ia.queued = true
		task.defer(update)
	end
end
L.input_actions_changed = queue_update

function L.forget_input_action(key_id)
	local action = ia.by_key[key_id]
	if action then
		ia.by_key[key_id] = nil
		ia.actions[action] = nil
	end
end

function L.input_action_input(input, began, processed)
	local n = MOUSE_KEYS[input.UserInputType.Name] or key_name(input.KeyCode)
	if not n then
		return
	end
	if began then
		if processed then
			return
		end
		ia.order += 1
		ia.held[n] = ia.order
	elseif ia.held[n] then
		ia.held[n] = nil
	else
		return
	end
	if next(ia.actions) then
		update()
	end
end

function L.input_action_changed(input)
	local kind = input.UserInputType.Name
	if kind == "Gamepad1" then
		local key, p = input.KeyCode.Name, input.Position
		ia.axes[key] = STICKS[key] and Vector2.new(p.X, p.Y) or p.Z
	elseif kind == "MouseWheel" then
		ia.wheel = input.Position.Z
	elseif kind == "MouseMovement" then
		local d = input.Delta
		ia.delta = Vector2.new(d.X, d.Y)
	end
	if next(ia.actions) then
		update()
	end
end

local function check_state(kind, v)
	local want = ({
		Bool = "boolean",
		Direction1D = "number",
		Direction2D = "Vector2",
		Direction3D = "Vector3",
		ViewportPosition = "Vector2",
	})[kind]
	if typeof(v) ~= want then
		error("Fire expects a " .. want .. " for a " .. kind .. " action", 0)
	end
end

local function state_signal_link(self, _, s)
	track(self, s)
end
add(signals, "InputAction", {
	Pressed = state_signal_link,
	Released = state_signal_link,
	StateChanged = state_signal_link,
})
add(methods, "InputAction", {
	GetState = function(self)
		local s = CURRENT
		track(self, s)
		local kind = kind_of(self)
		if s.ia_kind ~= kind or s.ia_state == nil then
			return ZERO[kind]
		end
		return s.ia_state
	end,
	Fire = function(self, state)
		local s = CURRENT
		track(self, s)
		local kind = kind_of(self)
		check_state(kind, state)
		if is_on(self) then
			s.ia_kind = kind
			set_state(self, s, kind, state)
		end
	end,
})
add(getters, "InputAction", {
	PreferredBinding = function(self)
		local last = game:GetService("UserInputService"):GetLastInputType().Name
		local function fits(b)
			if last == "Touch" then
				return b.UIButton ~= nil
			end
			local pad = is_pad_key(key_name(b.KeyCode))
			if not key_name(b.KeyCode) then
				for _, n in ipairs({ "Up", "Down", "Left", "Right" }) do
					pad = pad or is_pad_key(key_name(b[n]))
				end
			end
			return pad == (last == "Gamepad1")
		end
		local first
		for _, b in ipairs(bindings_of(self)) do
			first = first or b
			if fits(b) then
				return b
			end
		end
		return first
	end,
})
add(methods, "InputBinding", {
	Fire = function(self, state)
		if not (self.Type and self.Type.Name == "Scriptable") then
			error("Fire can only be called on a Scriptable InputBinding", 0)
		end
		local action = self.Parent
		if not action or action.ClassName ~= "InputAction" then
			return
		end
		local kind = kind_of(action)
		check_state(kind, state)
		local key = L.key_of(action)
		if not key then
			return
		end
		track(action, slot(key))
		ia.scripted[self] = state
		update()
	end,
})

local function label_binding(self)
	local action = self.InputAction
	return action and action.PreferredBinding
end

local function label_key(b, n)
	local k = key_name(b[n])
	if k and string.sub(k, 1, 6) == "Button" then
		return string.sub(k, 7)
	end
	return k
end
add(getters, "InputActionLabel", {
	ResolvedText = function(self)
		local b = label_binding(self)
		if not b then
			return ""
		end
		if b.DisplayName ~= "" then
			return b.DisplayName
		end
		local parts = {}
		for _, n in ipairs({ "PrimaryModifier", "SecondaryModifier", "KeyCode" }) do
			local k = label_key(b, n)
			if k then
				table.insert(parts, k)
			end
		end
		if #parts == 0 or not key_name(b.KeyCode) then
			local dirs = {}
			for _, n in ipairs({ "Up", "Left", "Down", "Right", "Forward", "Backward" }) do
				local k = label_key(b, n)
				if k then
					table.insert(dirs, k)
				end
			end
			if #dirs > 0 then
				table.insert(parts, table.concat(dirs, "/"))
			end
		end
		return table.concat(parts, " + ")
	end,
	ResolvedImageContent = function(self)
		local b = label_binding(self)
		return b and b.DisplayImage or ""
	end,
})

function L.refresh_action_labels(labels)
	local images = {}
	for i, label in ipairs(labels) do
		local text = label.ResolvedText
		if label.Text ~= text then
			label.Text = text
		end
		images[i] = label.ResolvedImageContent
	end
	return images
end

-- Ordered data stores, kept in one value of an ordinary data store. As
-- documented, they hold only whole numbers, and sort by value.
local function ordered_store(name, scope)
	local backing = service("DataStoreService"):GetDataStore(name .. " (ordered)", scope)
	local KEY = "values"
	local store = {}
	local function all()
		return backing:GetAsync(KEY) or {}
	end
	local function check_key(key)
		if type(key) ~= "string" or #key == 0 or #key > 50 then
			error("a key must be 1 to 50 characters", 3)
		end
	end
	local function whole(value, what)
		if type(value) ~= "number" or value ~= value or math.floor(value) ~= value then
			error(what .. " must be a whole number in an ordered data store", 3)
		end
		return value
	end
	function store.GetAsync(_, key)
		check_key(key)
		return all()[key]
	end
	function store.SetAsync(_, key, value)
		check_key(key)
		local t = all()
		t[key] = whole(value, "the value")
		backing:SetAsync(KEY, t)
	end
	function store.IncrementAsync(_, key, by)
		check_key(key)
		local t = all()
		if t[key] ~= nil and type(t[key]) ~= "number" then
			error(key .. " does not hold a number", 2)
		end
		t[key] = (t[key] or 0) + whole(by or 1, "the increment")
		backing:SetAsync(KEY, t)
		return t[key]
	end
	function store.UpdateAsync(_, key, fn)
		check_key(key)
		local t = all()
		local new = fn(t[key])
		if new ~= nil then
			t[key] = whole(new, "the value")
			backing:SetAsync(KEY, t)
		end
		return t[key]
	end
	function store.RemoveAsync(_, key)
		check_key(key)
		local t = all()
		local old = t[key]
		t[key] = nil
		backing:SetAsync(KEY, t)
		return old
	end
	function store.GetSortedAsync(_, ascending, size, min, max)
		if type(ascending) ~= "boolean" then
			error("GetSortedAsync expects whether to sort ascending first", 2)
		end
		size = size or 50
		if size < 1 or size > 100 then
			error("a page holds 1 to 100 entries", 2)
		end
		local rows = {}
		for key, value in pairs(all()) do
			if (not min or value >= min) and (not max or value <= max) then
				table.insert(rows, { key = key, value = value })
			end
		end
		table.sort(rows, function(a, b)
			if a.value == b.value then
				return a.key < b.key
			end
			if ascending then
				return a.value < b.value
			end
			return a.value > b.value
		end)
		return L.list_pages(rows, size)
	end
	store.Name = "Instance"
	store.ClassName = "OrderedDataStore"
	function store.IsA(_, class)
		return class == "OrderedDataStore" or class == "GlobalDataStore" or class == "Instance"
	end
	return setmetatable(store, {
		__typeof = "Instance",
		__index = function(_, k)
			if k == "Parent" then
				return service("DataStoreService")
			end
			error(tostring(k) .. " is not a valid member of OrderedDataStore", 2)
		end,
		__tostring = function()
			return name
		end,
	})
end
add(methods, "DataStoreService", {
	GetOrderedDataStore = function(_, name, scope)
		return ordered_store(name, scope)
	end,
	GetRequestBudgetForRequestType = function()
		return 100
	end,
	ListDataStoresAsync = function()
		return empty_pages()
	end,
})
plain_signals("Path", { "Blocked", "Unblocked" })

------------------------------------------------------------------------------
-- Services playlibre only pretends to have
------------------------------------------------------------------------------

local function filter(text)
	local ok, result = pcall(function()
		return service("TextService"):FilterStringAsync(text, 0):GetNonChatStringForBroadcastAsync()
	end)
	return ok and result or text
end

-- Memory stores are shared by every server of the game (playlibre-bus):
-- each call goes to the game's share and the script waits for the answer.
local MAX_EXPIRATION = 3888000
local function memory_call(op)
	local done, answer = L.bus_call(op)
	if not done then
		local ticket, waited = answer, 0
		while true do
			answer = L.bus_poll(ticket)
			if answer then
				break
			end
			if waited > 30 then
				error("the memory store didn't answer in time", 3)
			end
			waited += task.wait()
		end
	end
	if answer.answer == "failed" then
		error(answer.why, 3)
	end
	return answer
end
local function expiration_of(seconds)
	if seconds == nil then
		return MAX_EXPIRATION
	end
	return tonumber(seconds) or error("the expiration must be a number of seconds", 3)
end
local function bound_of(b)
	if b == nil then
		return nil
	end
	if type(b) ~= "table" then
		return { key = tostring(b) }
	end
	return { key = b.key, sort = b.sortKey }
end
local function memory_update(kind, name, key, fn, expiration, sorted)
	for _ = 1, 20 do
		local cur = memory_call({ op = "get", kind = kind, map = name, key = key })
		local value, sort = fn(cur.value, cur.sort)
		if value == nil then
			return nil
		end
		local set = memory_call({
			op = "set", kind = kind, map = name, key = key, value = value, sort = if sorted then sort else nil,
			expiration = expiration_of(expiration), if_version = cur.version,
		})
		if set.answer ~= "conflict" then
			if sorted then
				return value, sort
			end
			return value
		end
	end
	error("UpdateAsync gave up: the item kept changing", 3)
end
local function memory_pages(fetch)
	local pages = { IsFinished = false }
	local rows, next = fetch(nil)
	pages.IsFinished = next == nil
	function pages.GetCurrentPage()
		return rows
	end
	function pages.AdvanceToNextPageAsync()
		if next == nil then
			rows, pages.IsFinished = {}, true
			return
		end
		rows, next = fetch(next)
		pages.IsFinished = next == nil
	end
	return pages
end
local function memory_rows(items, sorted)
	local out = {}
	for _, row in ipairs(items) do
		table.insert(out, { key = row.key, value = row.value, sortKey = if sorted then row.sort else nil })
	end
	return out
end
local memory = { sorted = {}, hashes = {}, queues = {} }
local function memory_map(maps, name)
	name = tostring(name)
	local map = maps[name]
	if map then
		return map
	end
	local sorted = maps == memory.sorted
	local kind = if sorted then "sorted" else "hash"
	map = {}
	function map.GetAsync(_, key)
		local item = memory_call({ op = "get", kind = kind, map = name, key = tostring(key) })
		if sorted then
			return item.value, item.sort
		end
		return item.value
	end
	function map.SetAsync(_, key, value, expiration, sortKey)
		local set = memory_call({
			op = "set", kind = kind, map = name, key = tostring(key), value = value,
			sort = if sorted then sortKey else nil, expiration = expiration_of(expiration),
		})
		return set.existed
	end
	function map.UpdateAsync(_, key, fn, expiration)
		return memory_update(kind, name, tostring(key), fn, expiration, sorted)
	end
	function map.RemoveAsync(_, key)
		memory_call({ op = "remove", kind = kind, map = name, key = tostring(key) })
	end
	function map.GetSizeAsync()
		return memory_call({ op = "size", kind = kind, map = name }).size
	end
	if sorted then
		function map.GetRangeAsync(_, direction, count, lower, upper)
			local answer = memory_call({
				op = "range", map = name, ascending = direction ~= Enum.SortDirection.Descending,
				count = count or 200, lower = bound_of(lower), upper = bound_of(upper),
			})
			return memory_rows(answer.items, true)
		end
	end
	function map.ListItemsAsync(_, count)
		count = count or 200
		if sorted then
			return memory_pages(function(after)
				local answer = memory_call({
					op = "range", map = name, ascending = true, count = count,
					lower = if after then { key = after.key, sort = after.sort } else nil,
				})
				local items = answer.items
				local last = items[#items]
				return memory_rows(items, true), if #items == count and last then last else nil
			end)
		end
		return memory_pages(function(after)
			local answer = memory_call({ op = "list", map = name, count = count, after = after })
			return memory_rows(answer.items, false), answer.next
		end)
	end
	maps[name] = map
	return map
end
local function memory_queue(name, invisibility)
	name = tostring(name)
	invisibility = tonumber(invisibility) or 30
	local q = {}
	function q.AddAsync(_, value, expiration, priority)
		memory_call({
			op = "queue_add", queue = name, value = value, expiration = expiration_of(expiration),
			priority = tonumber(priority) or 0,
		})
	end
	function q.ReadAsync(_, count, all_or_nothing, wait_timeout)
		count = count or 1
		wait_timeout = tonumber(wait_timeout) or -1
		local waited = 0
		while true do
			local read = memory_call({
				op = "queue_read", queue = name, count = count, all_or_nothing = all_or_nothing == true,
				invisible_for = invisibility,
			})
			if #read.values > 0 then
				return read.values, read.id
			end
			if wait_timeout >= 0 and waited >= wait_timeout then
				return {}, ""
			end
			waited += task.wait(0.5)
		end
	end
	function q.RemoveAsync(_, id)
		if id ~= nil and id ~= "" then
			memory_call({ op = "queue_remove", queue = name, id = tostring(id) })
		end
	end
	function q.GetSizeAsync(_, exclude_invisible)
		return memory_call({ op = "queue_size", queue = name, exclude_invisible = exclude_invisible == true }).size
	end
	return q
end

local NOOP = function() end
local function returns(...)
	local v = table.pack(...)
	return function()
		return table.unpack(v, 1, v.n)
	end
end

-- Pictures scripts draw pixel by pixel. The pixels live here (so reading
-- them back works); once a frame, changed ones go to the renderer, which
-- shows them where an image's ImageContent names them.
local dirty_editables = {} -- key -> function that sends the pixels
local function mark_dirty(key, send)
	dirty_editables[key] = send
	L.picture_drawn()
end
function L.flush_editables()
	if next(dirty_editables) == nil then
		return
	end
	local list = dirty_editables
	dirty_editables = {}
	for _, send in pairs(list) do
		send()
	end
end
-- Puts the source pixel at `j` of `src` onto the one at `i` of `dst`.
local function blend(dst, i, src, j, mode)
	if mode == "Overwrite" then
		buffer.writeu32(dst, i, buffer.readu32(src, j))
		return
	end
	local sa = buffer.readu8(src, j + 3) / 255
	if sa <= 0 then
		return
	end
	local da = buffer.readu8(dst, i + 3) / 255
	local out_a = sa + da * (1 - sa)
	for c = 0, 2 do
		local s, d = buffer.readu8(src, j + c), buffer.readu8(dst, i + c)
		local v = if out_a > 0 then (s * sa + d * da * (1 - sa)) / out_a else 0
		buffer.writeu8(dst, i + c, math.clamp(math.floor(v + 0.5), 0, 255))
	end
	buffer.writeu8(dst, i + 3, math.clamp(math.floor(out_a * 255 + 0.5), 0, 255))
end

local editable_image
function editable_image(size)
	size = size or Vector2.new(512, 512)
	local w, h = math.max(1, math.floor(size.X)), math.max(1, math.floor(size.Y))
	if w > 4096 or h > 4096 then
		error("an EditableImage can be at most 4096 by 4096", 3)
	end
	local pixels = buffer.create(w * h * 4)
	local gone = false
	local key = L.editable_key()
	local function send()
		L.editable_store(key, w, h, if gone then nil else pixels)
	end
	local function check()
		if gone then
			error("the EditableImage was destroyed", 3)
		end
		mark_dirty(key, send)
	end
	local function rect(pos, sz)
		local x0, y0 = math.max(0, math.floor(pos.X)), math.max(0, math.floor(pos.Y))
		local x1, y1 = math.min(w, x0 + math.floor(sz.X)), math.min(h, y0 + math.floor(sz.Y))
		return x0, y0, x1, y1
	end
	local function rgba(color, transparency)
		local a = math.floor((1 - (transparency or 0)) * 255 + 0.5)
		return math.floor(color.R * 255 + 0.5) + math.floor(color.G * 255 + 0.5) * 256
			+ math.floor(color.B * 255 + 0.5) * 65536 + a * 16777216
	end
	local img
	img = L.stand_in("EditableImage", {
		kind = "EditableImage",
		props = { Name = "EditableImage" },
		getters = {
			Size = function()
				return Vector2.new(w, h)
			end,
		},
		methods = {
			Destroy = function()
				gone = true
				mark_dirty(key, send)
			end,
			WritePixelsBuffer = function(_, pos, sz, buf)
				check()
				local x0, y0, x1, y1 = rect(pos, sz)
				local sw = math.floor(sz.X)
				for y = y0, y1 - 1 do
					local from = ((y - y0) * sw) * 4
					local n = (x1 - x0) * 4
					if from + n <= buffer.len(buf) then
						buffer.copy(pixels, (y * w + x0) * 4, buf, from, n)
					end
				end
			end,
			ReadPixelsBuffer = function(_, pos, sz)
				check()
				local x0, y0, x1, y1 = rect(pos, sz)
				local sw = math.floor(sz.X)
				local out = buffer.create(math.max(0, sw * math.floor(sz.Y) * 4))
				for y = y0, y1 - 1 do
					buffer.copy(out, ((y - y0) * sw) * 4, pixels, (y * w + x0) * 4, (x1 - x0) * 4)
				end
				return out
			end,
			WritePixels = function(_, pos, sz, list)
				check()
				local x0, y0, x1, y1 = rect(pos, sz)
				local sw = math.floor(sz.X)
				for y = y0, y1 - 1 do
					for x = x0, x1 - 1 do
						local i = ((y - y0) * sw + (x - x0)) * 4
						for c = 0, 3 do
							local v = list[i + c + 1] or 0
							buffer.writeu8(pixels, (y * w + x) * 4 + c, math.clamp(math.floor(v * 255 + 0.5), 0, 255))
						end
					end
				end
			end,
			ReadPixels = function(_, pos, sz)
				check()
				local x0, y0, x1, y1 = rect(pos, sz)
				local out = {}
				for y = y0, y1 - 1 do
					for x = x0, x1 - 1 do
						for c = 0, 3 do
							table.insert(out, buffer.readu8(pixels, (y * w + x) * 4 + c) / 255)
						end
					end
				end
				return out
			end,
			DrawRectangle = function(_, pos, sz, color, transparency)
				check()
				local x0, y0, x1, y1 = rect(pos, sz)
				local v = rgba(color, transparency)
				for y = y0, y1 - 1 do
					for x = x0, x1 - 1 do
						buffer.writeu32(pixels, (y * w + x) * 4, v)
					end
				end
			end,
			DrawCircle = function(_, center, radius, color, transparency)
				check()
				local v = rgba(color, transparency)
				local r2 = radius * radius
				for y = math.max(0, math.floor(center.Y - radius)), math.min(h - 1, math.ceil(center.Y + radius)) do
					for x = math.max(0, math.floor(center.X - radius)), math.min(w - 1, math.ceil(center.X + radius)) do
						local dx, dy = x - center.X, y - center.Y
						if dx * dx + dy * dy <= r2 then
							buffer.writeu32(pixels, (y * w + x) * 4, v)
						end
					end
				end
			end,
			DrawLine = function(_, a, b, color, transparency)
				check()
				local v = rgba(color, transparency)
				local steps = math.max(math.abs(b.X - a.X), math.abs(b.Y - a.Y), 1)
				for i = 0, steps do
					local x = math.floor(a.X + (b.X - a.X) * i / steps + 0.5)
					local y = math.floor(a.Y + (b.Y - a.Y) * i / steps + 0.5)
					if x >= 0 and y >= 0 and x < w and y < h then
						buffer.writeu32(pixels, (y * w + x) * 4, v)
					end
				end
			end,
			DrawImage = function(_, pos, other, combine)
				check()
				local size = other.Size
				local from = other:ReadPixelsBuffer(Vector2.zero, size)
				local sw, sh = math.floor(size.X), math.floor(size.Y)
				local mode = typeof(combine) == "EnumItem" and combine.Name or tostring(combine or "AlphaBlend")
				local ox, oy = math.floor(pos.X), math.floor(pos.Y)
				for y = 0, sh - 1 do
					local ty = oy + y
					if ty >= 0 and ty < h then
						for x = 0, sw - 1 do
							local tx = ox + x
							if tx >= 0 and tx < w then
								blend(pixels, (ty * w + tx) * 4, from, (y * sw + x) * 4, mode)
							end
						end
					end
				end
			end,
			DrawImageTransformed = function(self, pos, scale, rotation, other, options)
				check()
				local size = other.Size
				local from = other:ReadPixelsBuffer(Vector2.zero, size)
				local sw, sh = math.floor(size.X), math.floor(size.Y)
				local pivot = options and options.PivotPoint or size / 2
				local mode = options and options.CombineType and options.CombineType.Name or "AlphaBlend"
				local a = math.rad(rotation or 0)
				local c, sn = math.cos(a), math.sin(a)
				local sx, sy = math.max(math.abs(scale.X), 1e-6), math.max(math.abs(scale.Y), 1e-6)
				local reach = (Vector2.new(sw * sx, sh * sy)).Magnitude
				for y = math.max(0, math.floor(pos.Y - reach)), math.min(h - 1, math.ceil(pos.Y + reach)) do
					for x = math.max(0, math.floor(pos.X - reach)), math.min(w - 1, math.ceil(pos.X + reach)) do
						local dx, dy = x + 0.5 - pos.X, y + 0.5 - pos.Y
						local u = (dx * c + dy * sn) / scale.X + pivot.X
						local v = (-dx * sn + dy * c) / scale.Y + pivot.Y
						local ux, vy = math.floor(u), math.floor(v)
						if ux >= 0 and vy >= 0 and ux < sw and vy < sh then
							blend(pixels, (y * w + x) * 4, from, (vy * sw + ux) * 4, mode)
						end
					end
				end
			end,
			DrawImageProjected = function() end,
			DrawTriangle = function(_, a, b, c, color, transparency)
				check()
				local v = rgba(color, transparency)
				local function edge(p, q, x, y)
					return (q.X - p.X) * (y - p.Y) - (q.Y - p.Y) * (x - p.X)
				end
				local area = edge(a, b, c.X, c.Y)
				if area == 0 then
					return
				end
				local x0 = math.max(0, math.floor(math.min(a.X, b.X, c.X)))
				local x1 = math.min(w - 1, math.ceil(math.max(a.X, b.X, c.X)))
				local y0 = math.max(0, math.floor(math.min(a.Y, b.Y, c.Y)))
				local y1 = math.min(h - 1, math.ceil(math.max(a.Y, b.Y, c.Y)))
				for y = y0, y1 do
					for x = x0, x1 do
						local px, py = x + 0.5, y + 0.5
						local e1, e2, e3 = edge(b, c, px, py), edge(c, a, px, py), edge(a, b, px, py)
						if (e1 >= 0 and e2 >= 0 and e3 >= 0) or (e1 <= 0 and e2 <= 0 and e3 <= 0) then
							buffer.writeu32(pixels, (y * w + x) * 4, v)
						end
					end
				end
			end,
			Crop = function(_, lo, hi)
				check()
				local x0, y0 = math.clamp(math.floor(lo.X), 0, w), math.clamp(math.floor(lo.Y), 0, h)
				local x1, y1 = math.clamp(math.floor(hi.X), x0, w), math.clamp(math.floor(hi.Y), y0, h)
				local nw, nh = math.max(1, x1 - x0), math.max(1, y1 - y0)
				local out = buffer.create(nw * nh * 4)
				for y = 0, math.min(nh, h - y0) - 1 do
					buffer.copy(out, y * nw * 4, pixels, ((y0 + y) * w + x0) * 4, math.min(nw, w - x0) * 4)
				end
				pixels, w, h = out, nw, nh
			end,
			Resize = function(_, size)
				check()
				local nw, nh = math.max(1, math.floor(size.X)), math.max(1, math.floor(size.Y))
				if nw > 4096 or nh > 4096 then
					error("an EditableImage can be at most 4096 by 4096", 2)
				end
				local out = buffer.create(nw * nh * 4)
				for y = 0, nh - 1 do
					local sy = math.min(h - 1, math.floor((y + 0.5) * h / nh))
					for x = 0, nw - 1 do
						local sx = math.min(w - 1, math.floor((x + 0.5) * w / nw))
						buffer.writeu32(out, (y * nw + x) * 4, buffer.readu32(pixels, (sy * w + sx) * 4))
					end
				end
				pixels, w, h = out, nw, nh
			end,
			Rotate = function(_, degrees, change_size)
				check()
				local a = math.rad(degrees)
				local c, sn = math.cos(a), math.sin(a)
				local nw, nh = w, h
				if change_size then
					nw = math.max(1, math.floor(math.abs(w * c) + math.abs(h * sn) + 0.5))
					nh = math.max(1, math.floor(math.abs(w * sn) + math.abs(h * c) + 0.5))
				end
				local out = buffer.create(nw * nh * 4)
				for y = 0, nh - 1 do
					for x = 0, nw - 1 do
						local dx, dy = x + 0.5 - nw / 2, y + 0.5 - nh / 2
						local sx = math.floor(dx * c + dy * sn + w / 2)
						local sy = math.floor(-dx * sn + dy * c + h / 2)
						if sx >= 0 and sy >= 0 and sx < w and sy < h then
							buffer.writeu32(out, (y * nw + x) * 4, buffer.readu32(pixels, (sy * w + sx) * 4))
						end
					end
				end
				pixels, w, h = out, nw, nh
			end,
			Copy = function()
				check()
				local copy = editable_image(Vector2.new(w, h))
				copy:WritePixelsBuffer(Vector2.zero, Vector2.new(w, h), pixels)
				return copy
			end,
			IsA = function(_, c)
				return c == "EditableImage" or c == "Object"
			end,
		},
	}, "editable:" .. key)
	editable_keys[img] = key
	return img
end
L.editable_image = editable_image
local mesh_count = 0
-- A mesh scripts build vertex by vertex. It keeps what it's given, so
-- reading it back and the queries on it work.
local mesh_sources = setmetatable({}, { __mode = "k" })
local function draw_mesh(part, source)
	local flat, per = source.corners()
	if #flat < per * 3 then
		return
	end
	local lo = Vector3.new(math.huge, math.huge, math.huge)
	local hi = -lo
	for i = 1, #flat, per do
		local v = Vector3.new(flat[i], flat[i + 1], flat[i + 2])
		lo, hi = lo:Min(v), hi:Max(v)
	end
	local id = if per == 8 then L.shaded_id(flat) else L.triangles_id(flat)
	if not id then
		return
	end
	source.parts[part] = true
	pcall(function()
		part.MeshId = id
		part.Size = (hi - lo):Max(Vector3.new(0.05, 0.05, 0.05))
	end)
end
local function editable_mesh()
	mesh_count += 1
	local ids = 0
	local function next_id()
		ids += 1
		return ids
	end
	local verts, faces = {}, {}
	local normals, uvs, colors, alphas = {}, {}, {}, {}
	local face_normals, face_uvs, face_colors = {}, {}, {}
	local function vertex(id)
		local v = verts[id]
		if not v then
			error("no vertex with id " .. tostring(id), 3)
		end
		return v
	end
	local function face(id)
		local f = faces[id]
		if not f then
			error("no face with id " .. tostring(id), 3)
		end
		return f
	end
	local function keys(t)
		local out = {}
		for k in pairs(t) do
			table.insert(out, k)
		end
		table.sort(out)
		return out
	end
	local function getter(t)
		return function(_, id)
			return t[id]
		end
	end
	local function setter(t)
		return function(_, id, v)
			if t[id] == nil then
				error("no item with id " .. tostring(id), 2)
			end
			t[id] = v
		end
	end
	local function face_lists(t)
		return function(_, id, list)
			face(id)
			t[id] = table.clone(list)
		end, function(_, id)
			face(id)
			return table.clone(t[id] or face(id))
		end
	end
	local set_fn, get_fn = face_lists(face_normals)
	local set_fu, get_fu = face_lists(face_uvs)
	local set_fc, get_fc = face_lists(face_colors)
	local source = { parts = setmetatable({}, { __mode = "k" }) }
	function source.corners()
		local out = {}
		local shaded = next(face_uvs) ~= nil or next(face_normals) ~= nil
		for _, id in ipairs(keys(faces)) do
			local f = faces[id]
			local a, b, c = verts[f[1]], verts[f[2]], verts[f[3]]
			if a and b and c then
				local fn, fu = face_normals[id] or {}, face_uvs[id] or {}
				for i, v in ipairs({ a, b, c }) do
					table.insert(out, v.X)
					table.insert(out, v.Y)
					table.insert(out, v.Z)
					if shaded then
						local n = normals[fn[i]] or Vector3.zero
						local uv = uvs[fu[i]] or Vector2.zero
						table.insert(out, n.X)
						table.insert(out, n.Y)
						table.insert(out, n.Z)
						table.insert(out, uv.X)
						table.insert(out, uv.Y)
					end
				end
			end
		end
		return out, if shaded then 8 else 3
	end
	local pending = false
	local function changed()
		if pending or next(source.parts) == nil then
			return
		end
		pending = true
		task.defer(function()
			pending = false
			for part in pairs(source.parts) do
				draw_mesh(part, source)
			end
		end)
	end
	local function watched(def)
		for _, name in ipairs({
			"AddTriangle",
			"RemoveFace",
			"SetPosition",
			"SetFaceVertices",
			"RemoveVertex",
			"RemoveUnused",
			"SetNormal",
			"SetUV",
			"SetFaceNormals",
			"SetFaceUVs",
		}) do
			local f = def.methods[name]
			def.methods[name] = function(...)
				local r = f(...)
				changed()
				return r
			end
		end
		return def
	end
	local obj = L.stand_in("EditableMesh", watched({
		props = { Name = "EditableMesh", SkinningEnabled = false },
		methods = {
			Destroy = NOOP,
			AddVertex = function(_, p)
				local id = next_id()
				verts[id] = p
				return id
			end,
			GetPosition = function(_, id)
				return vertex(id)
			end,
			SetPosition = function(_, id, p)
				vertex(id)
				verts[id] = p
			end,
			RemoveVertex = function(_, id)
				verts[id] = nil
			end,
			AddTriangle = function(_, a, b, c)
				vertex(a)
				vertex(b)
				vertex(c)
				local id = next_id()
				faces[id] = { a, b, c }
				return id
			end,
			RemoveFace = function(_, id)
				faces[id] = nil
				face_normals[id], face_uvs[id], face_colors[id] = nil, nil, nil
			end,
			GetFaceVertices = function(_, id)
				return table.clone(face(id))
			end,
			SetFaceVertices = function(_, id, list)
				face(id)
				faces[id] = table.clone(list)
			end,
			GetVertices = function()
				return keys(verts)
			end,
			GetFaces = function()
				return keys(faces)
			end,
			GetFacesWithAttribute = function(_, id)
				local out = {}
				for fid, f in pairs(faces) do
					if table.find(f, id) or table.find(face_normals[fid] or {}, id) or table.find(face_uvs[fid] or {}, id)
						or table.find(face_colors[fid] or {}, id) then
						table.insert(out, fid)
					end
				end
				table.sort(out)
				return out
			end,
			GetAdjacentVertices = function(_, id)
				local seen, out = {}, {}
				for _, f in pairs(faces) do
					if table.find(f, id) then
						for _, v in ipairs(f) do
							if v ~= id and not seen[v] then
								seen[v] = true
								table.insert(out, v)
							end
						end
					end
				end
				table.sort(out)
				return out
			end,
			GetAdjacentFaces = function(_, id)
				local f = face(id)
				local out = {}
				for other, g in pairs(faces) do
					if other ~= id then
						local shared = 0
						for _, v in ipairs(g) do
							if table.find(f, v) then
								shared += 1
							end
						end
						if shared >= 2 then
							table.insert(out, other)
						end
					end
				end
				table.sort(out)
				return out
			end,
			FindClosestVertex = function(_, p)
				local best, dist
				for id, v in pairs(verts) do
					local d = (v - p).Magnitude
					if not dist or d < dist then
						best, dist = id, d
					end
				end
				return best
			end,
			GetVerticesWithinSphere = function(_, center, radius)
				local out = {}
				for id, v in pairs(verts) do
					if (v - center).Magnitude <= radius then
						table.insert(out, id)
					end
				end
				table.sort(out)
				return out
			end,
			RemoveUnused = function()
				local used = {}
				for _, f in pairs(faces) do
					for _, v in ipairs(f) do
						used[v] = true
					end
				end
				local gone = {}
				for id in pairs(verts) do
					if not used[id] then
						verts[id] = nil
						table.insert(gone, id)
					end
				end
				table.sort(gone)
				return gone
			end,
			AddNormal = function(_, n)
				local id = next_id()
				normals[id] = n or Vector3.yAxis
				return id
			end,
			AddUV = function(_, uv)
				local id = next_id()
				uvs[id] = uv or Vector2.zero
				return id
			end,
			AddColor = function(_, color, alpha)
				local id = next_id()
				colors[id] = color or Color3.new(1, 1, 1)
				alphas[id] = alpha or 1
				return id
			end,
			GetNormal = getter(normals),
			SetNormal = setter(normals),
			GetUV = getter(uvs),
			SetUV = setter(uvs),
			GetColor = getter(colors),
			SetColor = setter(colors),
			GetColorAlpha = getter(alphas),
			SetColorAlpha = setter(alphas),
			GetNormals = function()
				return keys(normals)
			end,
			GetUVs = function()
				return keys(uvs)
			end,
			GetColors = function()
				return keys(colors)
			end,
			SetFaceNormals = set_fn,
			GetFaceNormals = get_fn,
			SetFaceUVs = set_fu,
			GetFaceUVs = get_fu,
			SetFaceColors = set_fc,
			GetFaceColors = get_fc,
			IdDebugString = function(_, id)
				return tostring(id)
			end,
		},
	}), "editablemesh:" .. mesh_count)
	mesh_sources[obj] = source
	return obj
end

local function picture_of(v)
	local key = type(v) == "table" and v.Object and editable_keys[v.Object]
	if key then
		return "editable://" .. key
	end
	return type(v) == "table" and v.Uri or ""
end
add(setters, "MeshPart", {
	MeshContent = function(self, v, s)
		local old = s.values.__mesh
		local was = type(old) == "table" and old.Object and mesh_sources[old.Object]
		if was then
			was.parts[self] = nil
		end
		s.values.__mesh = v
		local source = type(v) == "table" and v.Object and mesh_sources[v.Object]
		if source then
			draw_mesh(self, source)
		else
			pcall(function()
				self.MeshId = picture_of(v)
			end)
		end
	end,
})
add(getters, "MeshPart", {
	MeshContent = function(self, s)
		return stored(s, "__mesh", self.MeshId ~= "" and Content.fromUri(self.MeshId) or Content.none)
	end,
})

-- The Content properties of each class and the older property with the
-- same picture, sound or file as an address, which is the one that counts.
local CONTENT = {
	Animation = { AnimationContent = "AnimationId" },
	Beam = { TextureContent = "Texture" },
	ClickDetector = { CursorIconContent = "CursorIcon" },
	Decal = { TextureContent = "Texture", ColorMapContent = "Texture" },
	GuiObject = { ImageContent = "Image", HoverImageContent = "HoverImage", PressedImageContent = "PressedImage" },
	MeshPart = { TextureContent = "TextureID" },
	Pants = { PantsTemplateContent = "PantsTemplate" },
	ParticleEmitter = { TextureContent = "Texture" },
	ScrollingFrame = { TopImageContent = "TopImage", MidImageContent = "MidImage", BottomImageContent = "BottomImage" },
	Shirt = { ShirtTemplateContent = "ShirtTemplate" },
	ShirtGraphic = { TextureContent = "Graphic" },
	Sound = { AudioContent = "SoundId" },
	SpecialMesh = { MeshContent = "MeshId", TextureContent = "TextureId" },
	Texture = { TextureContent = "Texture", ColorMapContent = "Texture" },
	Tool = { TextureContent = "TextureId" },
	Trail = { TextureContent = "Texture" },
}
for class, list in pairs(CONTENT) do
	local set, get = {}, {}
	for name, address in pairs(list) do
		set[name] = function(self, v, s)
			s.values[name] = v
			self[address] = picture_of(v)
		end
		get[name] = function(self, s)
			local v, now = s.values[name], self[address]
			if v ~= nil and picture_of(v) == now then
				return v
			end
			return now ~= "" and Content.fromUri(now) or Content.none
		end
	end
	add(setters, class, set)
	add(getters, class, get)
end


local function none()
	return 0
end
local function heap_size()
	return collectgarbage("count") / 1024
end
-- How long the last frame took, in seconds, once something asks.
local step_time
function L.step_time()
	if not step_time then
		step_time = 1 / 60
		service("RunService").Heartbeat:Connect(function(dt)
			step_time = dt
		end)
	end
	return step_time
end
local function ping()
	local player = game:GetService("Players").LocalPlayer
	return player and player:GetNetworkPing() * 1000 or 0
end

function L.stats_item(name, read, format)
	return L.stand_in(name, {
		props = { Name = name, ClassName = "StatsItem", DisplayName = name },
		methods = {
			GetValue = read,
			GetValueString = function()
				return string.format(format, read())
			end,
		},
	}, "stats:" .. name)
end

function L.stats_group(name, items)
	return L.stand_in(name, {
		props = items,
		methods = {
			GetChildren = function()
				local list = {}
				for _, item in items do
					table.insert(list, item)
				end
				return list
			end,
			FindFirstChild = function(_, k)
				return items[k]
			end,
			WaitForChild = function(_, k)
				return items[k]
			end,
			GetValue = none,
		},
	}, "stats:" .. name)
end

local SERVICES = {
	-- Shared by every VM (see shared_table.rs).
	SharedTableRegistry = {
		methods = {
			GetSharedTable = function(_, name)
				return task.__shared_get(name)
			end,
			SetSharedTable = function(_, name, t)
				task.__shared_set(name, t)
			end,
		},
	},

	GamepadService = {
		props = { GamepadCursorEnabled = false },
		signals = { "GamepadThumbstick1Changed" },
		methods = {
			EnableGamepadCursor = NOOP,
			DisableGamepadCursor = NOOP,
		},
	},
	-- The reference platform's own menus live here; scripts can't put things in it there
	-- either, so it only needs to exist.
	CoreGui = { props = { SelectionImageObject = NIL } },
	AnimationClipProvider = {
		methods = {
			GetAnimationClipAsync = function(_, id)
				local sequence = L.registered_sequence(tostring(id))
				if sequence == nil then
					error("playlibre can't fetch the animation clip " .. tostring(id), 2)
				end
				return sequence:Clone()
			end,
			RegisterAnimationClip = returns(""),
		},
	},
	ScriptContext = {
		signals = { "Error" },
		methods = { SetTimeout = NOOP },
	},
	ExperienceService = {},
	AvatarEditorService = {
		signals = { "PromptSaveAvatarCompleted", "PromptAllowInventoryReadAccessCompleted" },
		methods = {
			PromptSaveAvatar = NOOP,
			PromptAllowInventoryReadAccess = NOOP,
			GetItemDetails = function()
				return {}
			end,
		},
	},
	ChangeHistoryService = {
		signals = { "OnUndo", "OnRedo" },
		methods = {
			SetWaypoint = NOOP,
			TryBeginRecording = returns(""),
			FinishRecording = NOOP,
			ResetWaypoints = NOOP,
		},
	},
	Selection = {
		signals = { "SelectionChanged" },
		methods = {
			Get = function()
				return {}
			end,
			Set = NOOP,
			Add = NOOP,
			Remove = NOOP,
		},
	},
	TextChatService = {
		props = {
			ChatVersion = "ChatVersion.TextChatService",
			CreateDefaultTextChannels = true,
			CreateDefaultCommands = true,
			OnIncomingMessage = NIL,
		},
		signals = { "MessageReceived", "SendingMessage", "BubbleDisplayed" },
		getters = {
			ChatWindowConfiguration = function()
				return L.chat_config("ChatWindowConfiguration", {
					Enabled = true, BackgroundColor3 = Color3.fromRGB(25, 27, 29), BackgroundTransparency = 0.3,
					TextColor3 = Color3.new(1, 1, 1), TextSize = 14, HeightScale = 1, WidthScale = 1,
					HorizontalAlignment = "HorizontalAlignment.Left", VerticalAlignment = "VerticalAlignment.Top",
					FontFace = NIL, TextStrokeTransparency = 0.5,
				})
			end,
			ChatInputBarConfiguration = function()
				return L.chat_config("ChatInputBarConfiguration", {
					Enabled = true, BackgroundColor3 = Color3.fromRGB(25, 27, 29), BackgroundTransparency = 0.2,
					TextColor3 = Color3.new(1, 1, 1), PlaceholderColor3 = Color3.fromRGB(178, 178, 178),
					KeyboardKeyCode = "KeyCode.Slash", TargetTextChannel = NIL, AutocompleteEnabled = true,
				})
			end,
			BubbleChatConfiguration = function()
				return L.chat_config("BubbleChatConfiguration", {
					Enabled = true, BubbleDuration = 15, MaxBubbles = 3, MaxDistance = 100, MinimizeDistance = 40,
					BackgroundColor3 = Color3.new(1, 1, 1), TextColor3 = Color3.fromRGB(57, 59, 61), TextSize = 16,
					VerticalStudsOffset = 0, BubblesSpacing = 6, TailVisible = true, LocalPlayerStudsOffset = Vector3.zero,
				})
			end,
			ChannelTabsConfiguration = function()
				return L.chat_config("ChannelTabsConfiguration", { Enabled = false })
			end,
			-- The usual channels and commands (made further down).
			TextChannels = function()
				return L.chat_text_channels()
			end,
			TextChatCommands = function()
				return L.chat_text_chat_commands()
			end,
		},
		methods = {
			CanUsersChatAsync = function()
				return true
			end,
			CanUserChatAsync = function()
				return true
			end,
			CanUsersDirectChatAsync = function()
				return true
			end,
			DisplayBubble = function() end,
			FindFirstChild = function(_, name)
				return L.chat_child(name)
			end,
			WaitForChild = function(_, name)
				return L.chat_child(name)
			end,
			GetChildren = function()
				return L.chat_children()
			end,
		},
	},
	Chat = {
		props = { BubbleChatEnabled = true, LoadDefaultChat = true },
		signals = { "Chatted" },
		methods = {
			Chat = function() end,
			FilterStringAsync = function(_, text)
				return filter(text)
			end,
			FilterStringForBroadcast = function(_, text)
				return filter(text)
			end,
			CanUserChatAsync = function()
				return true
			end,
			CanUsersChatAsync = function()
				return true
			end,
			SetBubbleChatSettings = function() end,
			RegisterChatCallback = function() end,
			InvokeChatCallback = function() end,
		},
	},
	LocalizationService = {
		props = { SystemLocaleId = "en-us", RobloxLocaleId = "en-us" },
	},
	GroupService = {
		methods = {
			GetGroupInfoAsync = function(_, id)
				local info = type(id) == "number" and select(2, L.ask_hub("group:" .. whole(id))) or nil
				if type(info) ~= "table" then
					error("there is no group " .. tostring(id), 2)
				end
				return info
			end,
			GetGroupsAsync = function(_, id)
				return table.clone(user_groups(id))
			end,
			GetAlliesAsync = function()
				return empty_pages()
			end,
			GetEnemiesAsync = function()
				return empty_pages()
			end,
		},
	},
	UserService = {
		methods = {
			GetUserInfosByUserIdsAsync = function(_, ids)
				local out = {}
				for _, id in ipairs(ids) do
					local p = player_with_id(id)
					if p then
						table.insert(out, { Id = id, Username = p.Name, DisplayName = p.DisplayName, HasVerifiedBadge = false })
					else
						local user = hub_user(id)
						if user then
							table.insert(out, {
								Id = id,
								Username = user.name,
								DisplayName = user.name,
								HasVerifiedBadge = user.verified == true,
							})
						end
					end
				end
				return out
			end,
		},
	},
	AssetService = {
		methods = {
			CreateEditableImage = function(_, options)
				return editable_image(options and options.Size)
			end,
			CreateEditableImageAsync = function(_, content, options)
				local obj = type(content) == "table" and content.Object
				if obj and editable_keys[obj] then
					return obj:Copy()
				end
				local uri = type(content) == "table" and content.Uri or type(content) == "string" and content
				local w, h, pixels
				if type(uri) == "string" then
					w, h, pixels = L.load_picture(uri)
				end
				if not pixels then
					return editable_image(options and options.Size)
				end
				local img = editable_image(Vector2.new(w, h))
				img:WritePixelsBuffer(Vector2.zero, Vector2.new(w, h), pixels)
				return img
			end,
			CreateEditableMesh = function()
				return editable_mesh()
			end,
			CreateEditableMeshAsync = function(_, content)
				local obj = type(content) == "table" and content.Object
				local source = obj and mesh_sources[obj]
				local uri = type(content) == "table" and content.Uri or type(content) == "string" and content
				local flat, per
				if source then
					flat, per = source.corners()
				elseif type(uri) == "string" then
					flat, per = L.load_mesh(uri), 8
				end
				local mesh = editable_mesh()
				if not flat then
					return mesh
				end
				local seen = {}
				for t = 1, #flat - per * 3 + 1, per * 3 do
					local ids, ns, us = {}, {}, {}
					for c = 0, 2 do
						local i = t + c * per
						local p = Vector3.new(flat[i], flat[i + 1], flat[i + 2])
						local key = tostring(p)
						seen[key] = seen[key] or mesh:AddVertex(p)
						ids[c + 1] = seen[key]
						if per == 8 then
							ns[c + 1] = mesh:AddNormal(Vector3.new(flat[i + 3], flat[i + 4], flat[i + 5]))
							us[c + 1] = mesh:AddUV(Vector2.new(flat[i + 6], flat[i + 7]))
						end
					end
					local f = mesh:AddTriangle(ids[1], ids[2], ids[3])
					if per == 8 then
						mesh:SetFaceNormals(f, ns)
						mesh:SetFaceUVs(f, us)
					end
				end
				return mesh
			end,
			CreateMeshPartAsync = function(_, c)
				local part = Instance.new("MeshPart")
				local obj = type(c) == "table" and c.Object
				local uri = type(c) == "table" and c.Uri or type(c) == "string" and c
				if obj and mesh_sources[obj] then
					draw_mesh(part, mesh_sources[obj])
				elseif type(uri) == "string" then
					pcall(function()
						part.MeshId = uri
					end)
				end
				return part
			end,
			GetGamePlacesAsync = function()
				local id = game.GameId
				if type(id) ~= "number" or id <= 0 then
					return empty_pages()
				end
				local _, places = L.ask_hub("places:" .. whole(id))
				return list_pages(type(places) == "table" and places or {})
			end,
			GetBundleDetailsAsync = function()
				error("bundles aren't available in playlibre", 2)
			end,
			CreatePlaceAsync = function()
				error("making places from scripts isn't available in playlibre", 2)
			end,
		},
	},
	InsertService = {
		methods = {
			LoadAsset = function(_, id)
				local key = type(id) == "number" and string.format("%d", id) or tostring(id)
				local done, text = L.ask_hub("asset:" .. key)
				if type(text) ~= "string" then
					error(done and ("there is no model " .. key .. " on the Hub") or ("loading model " .. key .. " needs the Hub"), 2)
				end
				return L.insert_model(text)
			end,
			LoadAssetVersion = function()
				error("loading assets isn't available in playlibre", 2)
			end,
			GetFreeModels = function()
				return {}
			end,
			GetFreeDecals = function()
				return {}
			end,
		},
	},
	MemoryStoreService = {
		methods = {
			GetSortedMap = function(_, name)
				return memory_map(memory.sorted, name)
			end,
			GetHashMap = function(_, name)
				return memory_map(memory.hashes, name)
			end,
			GetQueue = function(_, name, invisibility)
				return memory_queue(name, invisibility)
			end,
		},
	},
	-- (Game invites are in compat.rs.)
	SocialService = {
		signals = { "CallInviteStateChanged", "PhoneBookPromptClosed" },
		methods = {
			PromptPhoneBook = function() end,
		},
	},
	VoiceChatService = {
		methods = {
			IsVoiceEnabledForUserIdAsync = function()
				return false
			end,
		},
	},
	ProximityPromptService = {
		props = { Enabled = true, MaxPromptsVisible = 16, MaxIndicatorsVisible = 16 },
		signals = {
			"PromptTriggered", "PromptTriggerEnded", "PromptShown", "PromptHidden", "PromptButtonHoldBegan",
			"PromptButtonHoldEnded",
		},
	},
	KeyframeSequenceProvider = {
		methods = {
			RegisterKeyframeSequence = function(_, sequence)
				return L.register_sequence(sequence)
			end,
			-- Only sequences registered here: assets aren't fetched.
			GetKeyframeSequenceAsync = function(_, id)
				local sequence = L.registered_sequence(tostring(id))
				if sequence == nil then
					error("playlibre can't fetch the keyframe sequence " .. tostring(id), 2)
				end
				return sequence:Clone()
			end,
		},
	},
	LogService = {
		signals = { "MessageOut" },
		methods = {
			GetLogHistory = function()
				return {}
			end,
		},
	},
	ScriptContext = { signals = { "Error" } },
	AnalyticsService = (function()
		local quiet = {}
		for _, n in ipairs({
			"LogCustomEvent", "LogEconomyEvent", "LogFunnelStepEvent", "LogOnboardingFunnelStepEvent",
			"LogProgressionEvent", "LogProgressionCompleteEvent", "LogProgressionFailEvent",
			"LogProgressionStartEvent", "FireCustomEvent", "FireEvent", "FireInGameEconomyEvent",
			"FireLogEvent", "FirePlayerProgressionEvent",
		}) do
			quiet[n] = function() end
		end
		return { methods = quiet }
	end)(),
	ControllerService = {},
	CreatorStoreService = {},
	FriendService = {},
	Geometry = {},
	KeyboardService = {},
	MouseService = {},
	VirtualUser = {},
	AdService = {
		methods = {
			CreateAdRewardFromDevProductId = function(_, id)
				return table.freeze({ RewardType = "DevProduct", DevProductId = id })
			end,
			GetAdAvailabilityNowAsync = function()
				return { AdAvailabilityResult = Enum.AdAvailabilityResult.NoFill }
			end,
			GetCampaignEligibilityAsync = function()
				return { IsEligible = false }
			end,
			ShowRewardedVideoAdAsync = function()
				return Enum.ShowAdResult.AdNotReady
			end,
			RegisterAdOpportunityAsync = NOOP,
			RegisterDisclosureButton = NOOP,
			RegisterImpressionSource = NOOP,
			UnregisterAdOpportunity = NOOP,
			ShowVideoAd = NOOP,
		},
		signals = { "VideoAdClosed" },
	},
	ExperienceNotificationService = {
		signals = { "OptInPromptClosed" },
		methods = {
			CanPromptOptInAsync = returns(false),
			PromptOptIn = NOOP,
		},
	},
	GamePassService = {
		methods = {
			PlayerHasPass = function(_, player, id)
				return service("MarketplaceService"):UserOwnsGamePassAsync(player.UserId, id)
			end,
		},
	},
	GeometryService = (function()
		local function solid(op)
			return function(_, part, parts)
				if typeof(part) ~= "Instance" or not part:IsA("BasePart") then
					error(op .. " expects a part", 2)
				end
				return { part[op](part, parts) }
			end
		end
		local function missing(name)
			return function()
				error(name .. " isn't available in playlibre", 2)
			end
		end
		return {
			methods = {
				UnionAsync = solid("UnionAsync"),
				SubtractAsync = solid("SubtractAsync"),
				IntersectAsync = solid("IntersectAsync"),
				CalculateConstraintsToPreserve = function()
					return {}
				end,
				SplitApartAsync = missing("SplitApartAsync"),
				FragmentAsync = missing("FragmentAsync"),
				GenerateFragmentSites = missing("GenerateFragmentSites"),
				SweepPartAsync = missing("SweepPartAsync"),
			},
		}
	end)(),
	MatchmakingService = (function()
		local attributes = {}
		return {
			methods = {
				GetServerAttribute = function(_, name)
					if type(name) ~= "string" then
						return nil, "attribute name must be a string"
					end
					return attributes[name], nil
				end,
				SetServerAttribute = function(_, name, value)
					if type(name) ~= "string" then
						return false, "attribute name must be a string"
					end
					attributes[name] = value
					return true, nil
				end,
				InitializeServerAttributesForStudio = function(_, values)
					for k, v in pairs(type(values) == "table" and values or {}) do
						attributes[k] = v
					end
					return true, nil
				end,
			},
		}
	end)(),
	RecommendationService = {
		methods = {
			GenerateItemListAsync = function()
				return empty_pages()
			end,
			GetRecommendationItemAsync = function()
				error("recommendations aren't available in playlibre", 2)
			end,
			RegisterItemAsync = function()
				error("recommendations aren't available in playlibre", 2)
			end,
			RemoveItemAsync = NOOP,
			UpdateItemAsync = NOOP,
			LogActionEvent = NOOP,
			LogImpressionEvent = NOOP,
			LogPreferenceEvent = NOOP,
		},
	},
	VideoService = {
		methods = {
			CreateVideoSamplerAsync = function()
				error("video sampling isn't available in playlibre", 2)
			end,
		},
	},
	Stats = {
		-- (What the engine doesn't measure for scripts stays 0.)
		props = {
			DataReceiveKbps = 0, DataSendKbps = 0, PhysicsReceiveKbps = 0, PhysicsSendKbps = 0, ContactsCount = 0,
			PhysicsStepTime = 0, PhysicsStepTimeMs = 0, RenderCPUFrameTime = 0, RenderGPUFrameTime = 0,
			SceneDrawcallCount = 0, SceneTriangleCount = 0, ShadowsDrawcallCount = 0, ShadowsTriangleCount = 0,
			UI2DDrawcallCount = 0, UI2DTriangleCount = 0, UI3DDrawcallCount = 0, UI3DTriangleCount = 0,
			MemoryTrackingEnabled = false,
		},
		getters = {
			FrameTime = L.step_time,
			HeartbeatTime = L.step_time,
			HeartbeatTimeMs = function()
				return L.step_time() * 1000
			end,
			InstanceCount = function()
				return (L.counts())
			end,
			PrimitivesCount = function()
				return (select(2, L.counts()))
			end,
			MovingPrimitivesCount = function()
				return (select(3, L.counts()))
			end,
			Network = function()
				return L.stats_group("Network", {
					ServerStatsItem = L.stats_group("ServerStatsItem", {
						["Data Ping"] = L.stats_item("Data Ping", ping, "%.2f ms"),
						["Send kBps"] = L.stats_item("Send kBps", none, "%.2f KB/s"),
						["Receive kBps"] = L.stats_item("Receive kBps", none, "%.2f KB/s"),
					}),
				})
			end,
			PerformanceStats = function()
				return L.stats_group("PerformanceStats", {
					Memory = L.stats_item("Memory", heap_size, "%.2f MB"),
					Ping = L.stats_item("Ping", ping, "%.2f ms"),
					CPU = L.stats_item("CPU", none, "%.2f ms"),
					GPU = L.stats_item("GPU", none, "%.2f ms"),
				})
			end,
		},
		methods = {
			GetTotalMemoryUsageMb = function()
				return collectgarbage("count") / 1024
			end,
			FindFirstChild = function(self, name)
				local ok, child = pcall(function()
					return self[name]
				end)
				return ok and typeof(child) == "Instance" and child or nil
			end,
			WaitForChild = function(self, name)
				return self[name]
			end,
			GetMemoryUsageMbForTag = function()
				return 0
			end,
		},
	},
	TestService = {
		methods = {
			Check = function(_, ok, text)
				if not ok then
					warn(text)
				end
			end,
			Checkpoint = function() end,
			Done = function() end,
			Error = function(_, text)
				warn(text)
			end,
			Fail = function(_, text)
				warn(text)
			end,
			Message = function(_, text)
				print(text)
			end,
			Warn = function(_, ok, text)
				if not ok then
					warn(text)
				end
			end,
		},
	},
}

local resolved = {}
local function resolve(v)
	-- Enum defaults are written "Kind.Item" and looked up when first read
	-- (then kept: games read these every frame, and matching the text each
	-- time was most of the cost).
	local known = resolved[v]
	if known ~= nil then
		return known
	end
	if type(v) == "string" and v:find("^%u%w+%.%w+$") then
		local kind, item = v:match("^(%w+)%.(%w+)$")
		local ok, e = pcall(function()
			return Enum[kind][item]
		end)
		if ok and e ~= nil then
			resolved[v] = e
			return e
		end
	end
	return v
end
-- More members for the services made in compat.rs.
local SERVICE_EXTRAS = {
	GuiService = {
		props = {
			MenuIsOpen = false,
			SelectedObject = NIL,
			AutoSelectGuiEnabled = true,
			GuiNavigationEnabled = true,
			CoreGuiNavigationEnabled = true,
			ReducedMotionEnabled = false,
			TouchControlsEnabled = true,
			PreferredTransparency = 1,
			PreferredTextSize = "PreferredTextSize.Medium",
		},
		getters = {
			TopbarInset = function()
				return Rect.new(0, 0, 0, 0)
			end,
		},
		signals = { "MenuOpened", "MenuClosed", "ErrorMessageChanged", "UiMessageChanged", "NativeClose" },
		methods = {
			IsWindows = returns(false),
			SetMenuIsOpen = NOOP,
			InspectPlayerFromUserId = NOOP,
			InspectPlayerFromHumanoidDescription = NOOP,
			CloseInspectMenu = NOOP,
			Select = function(_, parent)
				L.gui_select_in(parent)
			end,
			AddSelectionParent = NOOP,
			RemoveSelectionGroup = NOOP,
			GetEmotesMenuOpen = returns(false),
			SetEmotesMenuOpen = NOOP,
			GetInspectMenuEnabled = returns(false),
			SetInspectMenuEnabled = NOOP,
			OpenBrowserWindow = NOOP,
			SetGameplayPausedNotificationEnabled = NOOP,
			GetGameplayPausedNotificationEnabled = returns(true),
		},
	},
	ContextActionService = {
		signals = { "LocalToolEquipped", "LocalToolUnequipped" },
		methods = {
			SetTitle = NOOP,
			SetImage = NOOP,
			SetDescription = NOOP,
			SetPosition = NOOP,
			GetAllBoundActionInfo = function()
				return {}
			end,
			GetBoundActionInfo = function()
				return {}
			end,
			GetCurrentLocalToolIcon = returns(""),
			BindActivate = NOOP,
			UnbindActivate = NOOP,
		},
	},
	MarketplaceService = {
		signals = { "PromptPremiumPurchaseFinished", "ProcessReceiptFinished" },
		methods = {
			PromptPremiumPurchase = NOOP,
			PromptSubscriptionPurchase = NOOP,
			PromptBundlePurchase = NOOP,
			UserOwnsGamePassAsync = returns(false),
			GetDeveloperProductsAsync = function()
				return L.key_pages({})
			end,
			GetSubscriptionProductInfoAsync = function()
				return {}
			end,
			GetUserSubscriptionStatusAsync = function()
				return { IsSubscribed = false, IsRenewing = false }
			end,
			GetUserSubscriptionPaymentHistoryAsync = function()
				return {}
			end,
		},
	},
	TeleportService = {
		signals = { "TeleportInitFailed", "LocalPlayerArrivedFromTeleport" },
		methods = {
			GetArrivingTeleportGui = NOOP,
			SetTeleportGui = NOOP,
			GetTeleportSetting = NOOP,
			SetTeleportSetting = NOOP,
		},
	},
	ContentProvider = {
		props = { RequestQueueSize = 0, BaseUrl = "" },
		methods = {
			GetAssetFetchStatus = function()
				return Enum.AssetFetchStatus.Success
			end,
		},
	},
	VRService = {
		props = { VREnabled = false, GuiInputUserCFrame = "UserCFrame.Head", AutomaticScaling = "VRScaling.World" },
		signals = { "UserCFrameChanged", "UserCFrameEnabled", "NavigationRequested" },
		methods = {
			GetUserCFrame = function()
				return CFrame.new()
			end,
			GetUserCFrameEnabled = returns(false),
			RecenterUserHeadCFrame = NOOP,
		},
	},
	-- On phones, the Touch motors run the phone's vibration motor (one
	-- motor, so Large and Small are the same); a controller's Large and
	-- Small motors run its two rumble motors.
	HapticService = {
		methods = {
			IsMotorSupported = function(_, kind, motor)
				local supported = (kind == Enum.UserInputType.Touch and L.can_vibrate())
					or (kind == Enum.UserInputType.Gamepad1 and L.can_rumble())
				return supported and (motor == Enum.VibrationMotor.Large or motor == Enum.VibrationMotor.Small)
			end,
			SetMotor = function(_, kind, motor, value)
				if kind ~= Enum.UserInputType.Touch and kind ~= Enum.UserInputType.Gamepad1 then
					return
				end
				L.motors = L.motors or {}
				L.motors[kind] = L.motors[kind] or {}
				local motors = L.motors[kind]
				motors[motor] = math.clamp(tonumber(value) or 0, 0, 1)
				if kind == Enum.UserInputType.Touch then
					local strongest = 0
					for _, v in motors do
						strongest = math.max(strongest, v)
					end
					L.set_vibration(strongest)
				else
					L.set_rumble(motors[Enum.VibrationMotor.Large] or 0, motors[Enum.VibrationMotor.Small] or 0)
				end
			end,
			GetMotor = function(_, kind, motor)
				local motors = L.motors and L.motors[kind]
				return motors and motors[motor] or 0
			end,
		},
	},
	TextService = {
		methods = {
			GetFamilyInfoAsync = function()
				return { Name = "", Faces = {} }
			end,
		},
	},
	PolicyService = {
		methods = {
			CanViewBrandProjectAsync = returns(false),
		},
	},
}

-- (found, value) for member `key` of a compat.rs service called `name`.
function L.service_extra(name, key)
	local def = SERVICE_EXTRAS[name]
	local key_id = "service:" .. name
	if def then
		if def.methods and def.methods[key] then
			return true, def.methods[key]
		end
		if def.getters and def.getters[key] then
			return true, def.getters[key]()
		end
		local s = slot(key_id)
		local v = s.values[key]
		if v ~= nil then
			if v == NIL then
				return true, nil
			end
			return true, v
		end
		local p = def.props and def.props[key]
		if p ~= nil then
			if p == NIL then
				return true, nil
			end
			return true, resolve(p)
		end
		if def.signals and table.find(def.signals, key) then
			local sig = s.signals[key]
			if not sig then
				sig = new_signal()
				s.signals[key] = sig
			end
			return true, sig
		end
	end
	local found, v = L.common(key_id, name, key)
	if not found then
		local plain = async_base(key)
		if plain and def and def.methods and def.methods[plain] then
			return true, def.methods[plain]
		end
	end
	return found, v
end

-- `__index` of a compat.rs service: its plain numbers and booleans, which
-- games ask for every frame, and `rest` for all else.
function L.service_reader(name, rest)
	local def = SERVICE_EXTRAS[name]
	local props = def and def.props
	if not props then
		return rest
	end
	local values = slot("service:" .. name).values
	return function(self, key)
		local v = values[key]
		if v == nil then
			v = props[key]
		end
		local t = type(v)
		if t == "boolean" or t == "number" then
			return v
		end
		return rest(self, key)
	end
end

-- Sets member `key` of a compat.rs service: true if it's one it has.
function L.service_extra_set(name, key, value)
	local def = SERVICE_EXTRAS[name]
	local key_id = "service:" .. name
	local s = slot(key_id)
	if (def and def.props and def.props[key] ~= nil) or s.values[key] ~= nil then
		local stored = value == nil and NIL or value
		if s.values[key] ~= stored then
			local before = s.values[key]
			s.values[key] = stored
			if name == "GuiService" and key == "SelectedObject" then
				L.gui_selection_moved(before, value)
			end
			L.fire_changed(key_id, key)
		end
		return true
	end
	return false
end

-- An object that stands in for an instance playlibre has no class for:
-- `def` lists its props (defaults), getters, signals and methods. Setting a
-- prop fires its GetPropertyChangedSignal event.
local function stand_in(name, def, key_id)
	local values, sigs = {}, {}
	for _, n in ipairs(def.signals or {}) do
		sigs[n] = new_signal()
	end
	local obj = {}
	setmetatable(obj, {
		__index = function(_, k)
			if def.methods and def.methods[k] then
				return def.methods[k]
			end
			if def.getters and def.getters[k] then
				local v = def.getters[k]()
				values[k] = v
				return v
			end
			if sigs[k] then
				return sigs[k]
			end
			local v = values[k]
			if v ~= nil then
				if v == NIL then
					return nil
				end
				return v
			end
			local p = def.props and def.props[k]
			if p ~= nil then
				if p == NIL then
					return nil
				end
				return resolve(p)
			end
			local found, common = L.common(key_id, name, k)
			if found then
				return common
			end
			local plain = async_base(k)
			if plain and def.methods and def.methods[plain] then
				return def.methods[plain]
			end
			error(tostring(k) .. " is not a valid member of " .. name, 0)
		end,
		__newindex = function(_, k, v)
			if (def.props and def.props[k] ~= nil) or values[k] ~= nil then
				local stored = v == nil and NIL or v
				if values[k] ~= stored then
					values[k] = stored
					L.fire_changed(key_id, k)
				end
				return
			end
			error(tostring(k) .. " is not a valid member of " .. name, 0)
		end,
		__tostring = function()
			return name
		end,
		__typeof = def.kind or "Instance",
	})
	return obj
end
L.stand_in = stand_in

local configs = {}
function L.chat_config(name, props)
	if not configs[name] then
		configs[name] = stand_in(name, { props = props }, "chat:" .. name)
	end
	return configs[name]
end

-- Fires signal `signal` of a service made here (ProximityPromptService's
-- PromptTriggered and the like), if a script has asked for that service.
function L.fire_service_signal(name, signal, ...)
	local obj = L.service(name)
	local sig = obj and obj[signal]
	if sig then
		sig:Fire(...)
	end
end

local made = {}
function L.service(name)
	if made[name] then
		return made[name]
	end
	local def = SERVICES[name]
	if not def then
		return nil
	end
	local obj = stand_in(name, def, "service:" .. name)
	made[name] = obj
	return obj
end


-- More of the reference platform's members ----------------------------------------------------

local function cell(v)
	return math.floor(v / 4)
end
-- Material variants live in the material service as real instances; the
-- engine finds a part's the same way these do.
local function material_name(m)
	if typeof(m) == "EnumItem" then
		return m.Name
	end
	return tostring(m)
end
add(props, "MaterialService", { Use2022Materials = true })
add(methods, "MaterialService", {
	GetMaterialVariant = function(self, material, name)
		return L.material_variant(self, material_name(material), tostring(name))
	end,
	GetBaseMaterialOverride = function(self, material)
		return L.material_override(self, material_name(material))
	end,
	SetBaseMaterialOverride = function(self, material, name)
		L.set_material_override(self, material_name(material), tostring(name or ""))
	end,
})

-- The sound service is a real service: what's in it is heard everywhere.
add(props, "SoundService", {
	AmbientReverb = "ReverbType.NoReverb",
	DistanceFactor = 3.33,
	DopplerScale = 1,
	RolloffScale = 1,
	RespectFilteringEnabled = true,
	VolumetricAudio = "VolumetricAudio.Automatic",
})
add(methods, "SoundService", {
	PlayLocalSound = function(_, sound)
		L.play_local_sound(sound)
	end,
	GetMixerTime = function()
		return time()
	end,
	SetListener = function(self, kind, value)
		local s = CURRENT
		local name = if typeof(kind) == "EnumItem" then kind.Name else tostring(kind)
		s.values.__listener = { kind, value }
		L.keep(self, "playlibre.listener", name)
		local cf = if typeof(value) == "CFrame" then value else nil
		L.keep(self, "playlibre.listenerAt", cf and cf.Position)
		L.keep(self, "playlibre.listenerLook", cf and cf.LookVector)
		L.keep(self, "playlibre.listenerUp", cf and cf.UpVector)
		L.keep(self, "playlibre.listenerObject", if typeof(value) == "Instance" then value else nil)
	end,
	GetListener = function()
		local l = CURRENT.values.__listener
		if l then
			return l[1], l[2]
		end
		return Enum.ListenerType.Camera, nil
	end,
})

add(methods, "Terrain", {
	WorldToCell = function(_, p)
		return Vector3.new(cell(p.X), cell(p.Y), cell(p.Z))
	end,
	WorldToCellPreferSolid = function(_, p)
		return Vector3.new(cell(p.X), cell(p.Y), cell(p.Z))
	end,
	WorldToCellPreferEmpty = function(_, p)
		return Vector3.new(cell(p.X), cell(p.Y), cell(p.Z))
	end,
	CellCenterToWorld = function(_, x, y, z)
		return Vector3.new(x * 4 + 2, y * 4 + 2, z * 4 + 2)
	end,
	CellCornerToWorld = function(_, x, y, z)
		return Vector3.new(x * 4, y * 4, z * 4)
	end,
	AutowedgeCell = function()
		return false
	end,
	AutowedgeCells = function() end,
	ConvertToSmooth = function() end,
})
add(getters, "Terrain", {
	MaxExtents = function()
		local big = 32000
		return Region3.new(Vector3.new(-big, -big, -big), Vector3.new(big, big, big))
	end,
})

L.described = setmetatable({}, { __mode = "k" })
function L.loose_hats(model)
	local head = model:FindFirstChild("Head")
	if not head or not head:IsA("BasePart") then
		return model
	end
	local lift = head.CFrame.UpVector * L.HAT_LIFT
	for _, a in ipairs(model:GetChildren()) do
		if a:IsA("Accessory") then
			for _, p in ipairs(a:GetDescendants()) do
				if p:IsA("BasePart") then
					p.CFrame = p.CFrame + lift
				end
			end
		end
	end
	return model
end

L.HAT_LIFT = 8.5

function L.copy_character(model)
	if typeof(model) ~= "Instance" or not model:FindFirstChildOfClass("Humanoid") then
		return nil
	end
	local ok, copy = pcall(function()
		model.Archivable = true
		for _, d in ipairs(model:GetDescendants()) do
			d.Archivable = true
		end
		return model:Clone()
	end)
	if not ok or not copy then
		return nil
	end
	for _, d in ipairs(copy:GetDescendants()) do
		if d:IsA("LuaSourceContainer") or d:IsA("ForceField") then
			d:Destroy()
		end
	end
	local h = copy:FindFirstChildOfClass("Humanoid")
	if h then
		h.Health = h.MaxHealth
	end
	return copy
end

add(methods, "Humanoid", {
	GetAppliedDescription = function(self)
		local d = Instance.new("HumanoidDescription")
		local model = self.Parent
		L.described[d] = model
		local colours = model and model:FindFirstChildOfClass("BodyColors")
		if colours then
			for _, limb in ipairs({ "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg" }) do
				pcall(function()
					d[limb .. "Color"] = colours[limb .. "Color3"]
				end)
			end
		end
		return d
	end,
	ApplyDescription = function() end,
	ApplyDescriptionReset = function() end,
	ApplyDescriptionClientServer = function() end,
})

local function made(self, op, others)
	local list = {}
	for _, o in ipairs(type(others) == "table" and others or {}) do
		if typeof(o) == "Instance" and o:IsA("BasePart") then
			table.insert(list, o)
		end
	end
	local id, x, y, z, sx, sy, sz = L.make_solid(op, self, list)
	if not id then
		error("could not make the shape", 3)
	end
	local turn = self.CFrame - self.CFrame.Position
	local u = self:Clone()
	u:ClearAllChildren()
	u.Name = op == "Intersect" and "Intersection" or "Union"
	L.set_solid(u, id, false)
	u.Size = Vector3.new(sx, sy, sz)
	u.CFrame = CFrame.new(x, y, z) * turn
	return u
end
add(methods, "BasePart", {
	UnionAsync = function(self, others)
		return made(self, "Union", others)
	end,
	SubtractAsync = function(self, others)
		return made(self, "Subtract", others)
	end,
	IntersectAsync = function(self, others)
		return made(self, "Intersect", others)
	end,
})

local function player_time(s)
	local v = s.values
	local t = v.__time or 0
	if v.__started then
		t += (os.clock() - v.__started) * stored(s, "Speed", 1)
	end
	return t
end
add(props, "AnimationPlayer", { AutoPlay = true, Enabled = true, Loop = true, Speed = 1 })
add(getters, "AnimationPlayer", {
	AnimationContent = function(_, s)
		return stored(s, "__content", Content.none)
	end,
	IsPlaying = function(_, s)
		return s.values.__started ~= nil
	end,
	TimePosition = function(_, s)
		return player_time(s)
	end,
})
add(setters, "AnimationPlayer", {
	AnimationContent = function(_, value, s)
		s.values.__content = value
	end,
	TimePosition = function(_, value, s)
		s.values.__time = tonumber(value) or 0
		if s.values.__started then
			s.values.__started = os.clock()
		end
	end,
	Speed = function(_, value, s)
		s.values.__time = player_time(s)
		if s.values.__started then
			s.values.__started = os.clock()
		end
		s.values.Speed = value
	end,
})
add(methods, "AnimationPlayer", {
	Play = function()
		local s = CURRENT
		if not s.values.__started then
			s.values.__started = os.clock()
		end
	end,
	Pause = function()
		local s = CURRENT
		s.values.__time = player_time(s)
		s.values.__started = nil
	end,
	Stop = function()
		local s = CURRENT
		local was = s.values.__started ~= nil
		s.values.__started = nil
		s.values.__time = 0
		if was and s.signals.Stopped then
			s.signals.Stopped:Fire()
		end
	end,
	GetParameter = function(_, name)
		local p = CURRENT.values.__parameters
		return p and p[name]
	end,
	SetParameter = function(_, name, value)
		local s = CURRENT
		s.values.__parameters = s.values.__parameters or {}
		s.values.__parameters[name] = value
	end,
})
plain_signals("AnimationPlayer", { "Ended", "Stopped" })

add(props, "ParticleEmitter2D", {
	Acceleration = Vector2.zero,
	Blend = 0,
	Brightness = 1,
	Color = ColorSequence.new(Color3.new(1, 1, 1)),
	Drag = 0,
	EmissionAngle = 0,
	EmissionMode = "ParticleEmitter2DEmissionMode.Point",
	EmissionOffset = Vector2.zero,
	EmissionSpread = Vector2.zero,
	Enabled = true,
	FlipbookBlendFrames = false,
	FlipbookFramerate = NumberRange.new(1),
	FlipbookLayout = "ParticleFlipbookLayout.None",
	FlipbookMode = "ParticleFlipbookMode.Loop",
	FlipbookSizeX = 1,
	FlipbookSizeY = 1,
	FlipbookStartRandom = false,
	Lifetime = NumberRange.new(5, 10),
	LightInfluence = 0,
	LockedToParent = false,
	Rate = 20,
	Rotation = NumberRange.new(0),
	RotSpeed = NumberRange.new(0),
	Size = NumberSequence.new(10),
	Speed = NumberRange.new(50),
	SpreadAngle = 0,
	Squash = NumberSequence.new(0),
	TimeScale = 1,
	Transparency = NumberSequence.new(0),
	ZIndex = 1,
})
add(getters, "ParticleEmitter2D", {
	TextureContent = function(_, s)
		return stored(s, "__texture", Content.none)
	end,
})
add(setters, "ParticleEmitter2D", {
	TextureContent = function(_, value, s)
		s.values.__texture = value
	end,
})
add(methods, "ParticleEmitter2D", { Emit = NOOP, Clear = NOOP })

plain_signals("Dialog", { "DialogChoiceSelected" })

plain_signals("UIPageLayout", { "PageEnter", "PageLeave", "Stopped" })

add(methods, "RunService", {
	IsRunning = function()
		return true
	end,
})

add(props, "Mouse", {
	TargetFilter = NIL,
	Icon = "",
	TargetSurface = "NormalId.Top",
	ViewSizeX = 0,
	ViewSizeY = 0,
})
add(getters, "Mouse", {
	UnitRay = function(self)
		local hit = self.Hit.Position
		local cam = workspace.CurrentCamera
		local origin = cam and cam.CFrame.Position or Vector3.zero
		return Ray.new(origin, (hit - origin).Unit)
	end,
	Origin = function()
		local cam = workspace.CurrentCamera
		return cam and cam.CFrame or CFrame.new()
	end,
})
plain_signals("Mouse", { "Button2Down", "Button2Up", "Move", "Idle", "WheelForward", "WheelBackward" })

-- Pages of `rows`, `size` to a page.
function L.list_pages(rows, size)
	size = math.max(1, size or 50)
	local page = 0
	local pages = { IsFinished = #rows <= size }
	function pages.GetCurrentPage()
		return table.move(rows, page * size + 1, math.min((page + 1) * size, #rows), 1, {})
	end
	function pages.AdvanceToNextPageAsync()
		if pages.IsFinished then
			return
		end
		page += 1
		pages.IsFinished = (page + 1) * size >= #rows
	end
	return pages
end

function L.key_pages(keys)
	local list = {}
	for _, k in ipairs(keys) do
		table.insert(list, { KeyName = k })
	end
	local pages = { IsFinished = true }
	function pages.GetCurrentPage()
		return list
	end
	function pages.AdvanceToNextPageAsync() end
	return pages
end

------------------------------------------------------------------------------
-- Looking members up
------------------------------------------------------------------------------

-- More members games reach for ----------------------------------------------

add(methods, "DataStoreService", {
	GetGlobalDataStore = function(self)
		return self:GetDataStore("global")
	end,
})
add(methods, "PlayerGui", {
	GetGuiObjectsAtPosition = function(self, x, y)
		return L.gui_at(self, x, y)
	end,
	GetTopbarTransparency = function()
		return 0.5
	end,
	SetTopbarTransparency = function() end,
})
plain_signals("PlayerGui", { "TopbarTransparencyChangedSignal" })
add(methods, "TweenService", {
	-- Moves `current` toward `target` like a critically damped spring;
	-- returns the new value and velocity.
	SmoothDamp = function(_, current, target, velocity, smooth_time, max_speed, dt)
		smooth_time = math.max(smooth_time or 0.1, 1e-4)
		dt = dt or 1 / 60
		local omega = 2 / smooth_time
		local x = omega * dt
		local exp = 1 / (1 + x + 0.48 * x * x + 0.235 * x * x * x)
		local change = current - target
		local temp = (velocity + change * omega) * dt
		local new_velocity = (velocity - temp * omega) * exp
		return target + (change + temp) * exp, new_velocity
	end,
})
add(props, "Terrain", { Decoration = false, MaxExtents = NIL })
-- Everything is always loaded: streaming settings are kept but change nothing.
add(props, "Workspace", {
	StreamingEnabled = false,
	StreamingMinRadius = 64,
	StreamingTargetRadius = 1024,
	StreamingIntegrityMode = "StreamingIntegrityMode.Default",
	StreamOutBehavior = "StreamOutBehavior.Default",
	ModelStreamingBehavior = "ModelStreamingBehavior.Default",
	SignalBehavior = "SignalBehavior.Default",
	PhysicsSteppingMethod = "PhysicsSteppingMethod.Default",
	FluidForces = "FluidForces.Default",
	TouchesUseCollisionGroups = false,
	AirDensity = 0.0012,
	GlobalWind = Vector3.zero,
})
plain_signals("Workspace", { "PersistentLoaded" })
-- The engine moves the parts it can; one that needs more (or is a mistake)
-- it stops at, and that one is set as any CFrame is.
local function bulk_move(_, parts, cframes)
	local i = L.move_parts(parts, cframes, 1)
	while parts[i] ~= nil do
		if cframes[i] then
			parts[i].CFrame = cframes[i]
		end
		i = L.move_parts(parts, cframes, i + 1)
	end
end
add(methods, "Workspace", {
	ArePartsTouchingOthers = function(_, parts)
		for _, p in ipairs(parts) do
			if #p:GetTouchingParts() > 0 then
				return true
			end
		end
		return false
	end,
	BulkMoveTo = bulk_move,
	JoinToOutsiders = function() end,
	UnjoinFromOutsiders = function() end,
	SetInsertPoint = function() end,
})
add(methods, "BasePart", {
	GetClosestPointOnSurface = function(self, point)
		-- The nearest point of the part's box.
		local local_point = self.CFrame:PointToObjectSpace(point)
		local half = self.Size / 2
		local clamped = Vector3.new(
			math.clamp(local_point.X, -half.X, half.X),
			math.clamp(local_point.Y, -half.Y, half.Y),
			math.clamp(local_point.Z, -half.Z, half.Z)
		)
		return self.CFrame:PointToWorldSpace(clamped)
	end,
	IsInRadius = function(self, point, radius)
		return (self.Position - point).Magnitude <= radius
	end,
})
plain_signals("Team", { "PlayerAdded", "PlayerRemoved" })
-- TextChatService ------------------------------------------------------------
-- PlayLibre has no chat window, but games still talk through their channels:
-- system messages, chat tags set in OnIncomingMessage and slash commands.
-- Messages go round this computer the way the documentation says, and system
-- messages are also printed to the output.

plain_signals("TextChannel", { "MessageReceived" })
add(props, "TextChannel", { OnIncomingMessage = NIL, ShouldDeliverCallback = NIL })
plain_signals("TextChatCommand", { "Triggered" })
add(props, "TextChatCommand", { Enabled = true })

local chat = { folders = {}, sources = {}, next_id = 0 }

local function chat_service()
	return service("TextChatService")
end

-- The folders TextChatService keeps its channels and commands in. Made
-- once, so what a script connects to is what messages arrive on.
local function chat_folder(name, fill)
	local folder = chat.folders[name]
	if not folder then
		folder = Instance.new("Folder")
		folder.Name = name
		fill(folder)
		chat.folders[name] = folder
	end
	return folder
end

local DEFAULT_COMMANDS = {
	{ "RBXClearCommand", "/clear", "/cls" },
	{ "RBXConsoleCommand", "/console", "" },
	{ "RBXEmoteCommand", "/emote", "/e" },
	{ "RBXHelpCommand", "/help", "/?" },
	{ "RBXMuteCommand", "/mute", "/m" },
	{ "RBXTeamCommand", "/team", "/t" },
	{ "RBXUnmuteCommand", "/unmute", "/um" },
	{ "RBXVersionCommand", "/version", "/v" },
	{ "RBXWhisperCommand", "/whisper", "/w" },
}

local function text_channels()
	return chat_folder("TextChannels", function(folder)
		if chat_service().CreateDefaultTextChannels == false then
			return
		end
		for _, n in ipairs({ "RBXGeneral", "RBXSystem" }) do
			local c = Instance.new("TextChannel")
			c.Name = n
			c.Parent = folder
		end
	end)
end

local function text_chat_commands()
	return chat_folder("TextChatCommands", function(folder)
		if chat_service().CreateDefaultCommands == false then
			return
		end
		for _, d in ipairs(DEFAULT_COMMANDS) do
			local c = Instance.new("TextChatCommand")
			c.Name = d[1]
			c.PrimaryAlias = d[2]
			c.SecondaryAlias = d[3]
			c.Parent = folder
		end
	end)
end

local function chat_children()
	return { text_channels(), text_chat_commands() }
end

-- Who can speak in a channel (the engine makes these; scripts can't).
local function new_text_source(name, user_id)
	chat.next_id += 1
	return stand_in("TextSource", {
		props = { Name = name, UserId = user_id or 0, CanSend = true },
	}, "textsource:" .. chat.next_id)
end

-- The local player's TextSource in `channel`: who sent a message.
local function text_source(channel)
	local player = game:GetService("Players").LocalPlayer
	if not player then
		return nil
	end
	local source = chat.sources[channel]
	if not source then
		source = new_text_source(player.Name, player.UserId)
		chat.sources[channel] = source
	end
	return source
end

local function new_message(channel, text, source, metadata)
	chat.next_id += 1
	local id = service("HttpService"):GenerateGUID(false)
	return stand_in("TextChatMessage", {
		props = {
			Text = text,
			PrefixText = "",
			MessageId = id,
			Metadata = metadata or "",
			Status = Enum.TextChatMessageStatus.Success,
			TextChannel = channel,
			TextSource = source or NIL,
			Timestamp = DateTime.now(),
			Translation = "",
			BubbleChatMessageProperties = NIL,
		},
	}, "chatmsg:" .. id)
end

-- Runs an OnIncomingMessage callback and applies what it hands back.
local function incoming(callback, message)
	if type(callback) ~= "function" then
		return
	end
	local ok, props = pcall(callback, message)
	if not ok then
		task.spawn(error, props, 0)
		return
	end
	if props == nil then
		return
	end
	local function take(key)
		local ok2, v = pcall(function()
			return props[key]
		end)
		if ok2 and v ~= nil and v ~= "" then
			message[key] = v
		end
	end
	take("PrefixText")
	take("Text")
	take("Translation")
end

local function deliver(channel, message)
	incoming(channel.OnIncomingMessage, message)
	incoming(chat_service().OnIncomingMessage, message)
	channel.MessageReceived:Fire(message)
	chat_service().MessageReceived:Fire(message)
end

-- A slash command `text` names, if it is one.
local function find_command(text)
	local word = string.lower(string.match(text, "^(%S+)") or "")
	if string.sub(word, 1, 1) ~= "/" then
		return nil
	end
	for _, c in ipairs(text_chat_commands():GetDescendants()) do
		if c:IsA("TextChatCommand") and c.Enabled ~= false then
			local primary, secondary = string.lower(c.PrimaryAlias or ""), string.lower(c.SecondaryAlias or "")
			if (primary ~= "" and word == primary) or (secondary ~= "" and word == secondary) then
				return c
			end
		end
	end
	return nil
end

-- A player's TextSource, the same one each time: who a command came from.
local function player_source(player)
	chat.players = chat.players or setmetatable({}, { __mode = "k" })
	local source = chat.players[player]
	if not source then
		source = new_text_source(player.Name, player.UserId)
		chat.players[player] = source
	end
	return source
end

-- `player` typed `text` in the game's chat box. Fires what admin scripts
-- and chat commands listen to: the player's `Chatted` (always, slash
-- commands included, as the emote and admin scripts expect) and a
-- matching TextChatCommand's `Triggered`. On the player's own computer the
-- line also arrives on RBXGeneral, as a message sent with SendAsync would.
function L.player_chatted(player, text)
	text = tostring(text)
	local command = find_command(text)
	if command then
		pcall(function()
			command.Triggered:Fire(player_source(player), text)
		end)
	end
	pcall(function()
		player.Chatted:Fire(text)
	end)
	if not command and player == game:GetService("Players").LocalPlayer then
		local general = text_channels():FindFirstChild("RBXGeneral")
		if general then
			local message = new_message(general, text, text_source(general))
			deliver(general, message)
		end
	end
end

L.chat_text_channels = text_channels
L.chat_text_chat_commands = text_chat_commands
L.chat_children = chat_children
function L.chat_child(name)
	for _, c in ipairs(chat_children()) do
		if c.Name == name then
			return c
		end
	end
	return nil
end

add(methods, "TextChannel", {
	DisplaySystemMessage = function(self, text, metadata)
		text = tostring(text)
		print(text)
		local message = new_message(self, text, nil, metadata)
		deliver(self, message)
		return message
	end,
	SendAsync = function(self, text, metadata)
		text = tostring(text)
		local source = text_source(self)
		local message = new_message(self, text, source, metadata)
		message.Status = Enum.TextChatMessageStatus.Sending
		chat_service().SendingMessage:Fire(message)
		local command = find_command(text)
		if command then
			command.Triggered:Fire(source, text)
			message.Status = Enum.TextChatMessageStatus.Success
			return message
		end
		message.Status = Enum.TextChatMessageStatus.Success
		local player = game:GetService("Players").LocalPlayer
		if player then
			pcall(function()
				player.Chatted:Fire(text)
			end)
		end
		deliver(self, message)
		return message
	end,
	AddUserAsync = function(_, user_id)
		local player = game:GetService("Players"):GetPlayerByUserId(user_id)
		return new_text_source(player and player.Name or tostring(user_id), user_id), true
	end,
	SetDirectChatRequester = function() end,
})
add(methods, "CollectionService", {
	GetAllTags = function()
		local seen, list = {}, {}
		for _, d in ipairs(game:GetDescendants()) do
			for _, t in ipairs(d:GetTags()) do
				if not seen[t] then
					seen[t] = true
					table.insert(list, t)
				end
			end
		end
		return list
	end,
})
plain_signals("CollectionService", { "TagAdded", "TagRemoved" })
add(methods, "WorldModel", {
	BulkMoveTo = bulk_move,
})
-- Buttons and text boxes can be selected with a controller; other GUI
-- objects only once a script says so.
for _, class in ipairs({ "TextButton", "ImageButton", "TextBox" }) do
	add(props, class, { Selectable = true })
end
add(props, "VideoFrame", { Playing = false, TimeLength = 0, TimePosition = 0, Volume = 1, Looped = false })
add(getters, "VideoFrame", {
	IsLoaded = function()
		return false
	end,
})
add(methods, "VideoFrame", {
	Play = function(self)
		self.Playing = true
	end,
	Pause = function(self)
		self.Playing = false
	end,
})
plain_signals("VideoFrame", { "Played", "Paused", "Ended", "Loaded", "DidLoop" })
add(methods, "HumanoidDescription", {
	GetAccessories = function(_, include_rigid)
		return table.clone(CURRENT.values.__accessories or {})
	end,
	SetAccessories = function(_, list)
		CURRENT.values.__accessories = table.clone(list)
	end,
	GetEmotes = function()
		return table.clone(CURRENT.values.__emotes or {})
	end,
	SetEmotes = function(_, emotes)
		CURRENT.values.__emotes = table.clone(emotes)
	end,
	AddEmote = function(_, name, id)
		local e = CURRENT.values.__emotes or {}
		e[name] = e[name] or {}
		table.insert(e[name], id)
		CURRENT.values.__emotes = e
	end,
	RemoveEmote = function(_, name)
		local e = CURRENT.values.__emotes
		if e then
			e[name] = nil
		end
	end,
	GetEquippedEmotes = function()
		return table.clone(CURRENT.values.__equipped or {})
	end,
	SetEquippedEmotes = function(_, list)
		CURRENT.values.__equipped = table.clone(list)
	end,
})
add(methods, "RunService", {
	-- Off: the 3D view isn't drawn (a loading screen covers it anyway).
	Set3dRenderingEnabled = function(_, on)
		L.set_3d_rendering(on ~= false)
	end,
	BindToSimulation = function(_, fn)
		return game:GetService("RunService").PreSimulation:Connect(fn)
	end,
})

local RIGID = {
	Weld = true,
	ManualWeld = true,
	Snap = true,
	Glue = true,
	Motor = true,
	Motor6D = true,
	WeldConstraint = true,
	RigidConstraint = true,
}

local function top_of(obj)
	local at = obj
	while at.Parent ~= nil and at.Parent ~= game do
		at = at.Parent
	end
	return at
end

local function ends_of(j)
	local ok, a, b = pcall(function()
		if j:IsA("JointInstance") or j:IsA("WeldConstraint") or j:IsA("NoCollisionConstraint") then
			return j.Part0, j.Part1
		end
		local a0, a1 = j.Attachment0, j.Attachment1
		return a0 and a0.Parent, a1 and a1.Parent
	end)
	if ok then
		return a, b
	end
	return nil, nil
end

local function is_joint(d)
	return d:IsA("JointInstance") or d:IsA("WeldConstraint") or d:IsA("Constraint") or d:IsA("NoCollisionConstraint")
		or d.ClassName == "RigidConstraint"
end

local function joints_of(part)
	local list = {}
	for _, d in ipairs(top_of(part):GetDescendants()) do
		if is_joint(d) then
			local a, b = ends_of(d)
			if a == part or b == part then
				table.insert(list, d)
			end
		end
	end
	return list
end

local function enabled(j)
	local ok, on = pcall(function()
		return j.Enabled
	end)
	return not ok or on ~= false
end

local function assembly(part, recursive)
	local found, list = { [part] = true }, { part }
	local i = 1
	while list[i] do
		local at = list[i]
		for _, j in ipairs(joints_of(at)) do
			if RIGID[j.ClassName] and enabled(j) then
				local a, b = ends_of(j)
				local other = a == at and b or a
				if other and other:IsA("BasePart") and not found[other] then
					found[other] = true
					table.insert(list, other)
				end
			end
		end
		if not recursive then
			break
		end
		i += 1
	end
	return list
end

add(methods, "BasePart", {
	GetRootPart = function(self)
		return self.AssemblyRootPart
	end,
	IsGrounded = function(self)
		for _, p in ipairs(assembly(self, true)) do
			if p.Anchored then
				return true
			end
		end
		return false
	end,
	GetNoCollisionConstraints = function(self)
		local list = {}
		for _, j in ipairs(joints_of(self)) do
			if j:IsA("NoCollisionConstraint") then
				table.insert(list, j)
			end
		end
		return list
	end,
	CanCollideWith = function(self, other)
		if typeof(other) ~= "Instance" or not other:IsA("BasePart") then
			error("CanCollideWith expects a part", 2)
		end
		if not (self.CanCollide and other.CanCollide) then
			return false
		end
		for _, j in ipairs(joints_of(self)) do
			if j:IsA("NoCollisionConstraint") and enabled(j) then
				local a, b = ends_of(j)
				if a == other or b == other then
					return false
				end
			end
		end
		return game:GetService("PhysicsService"):CollisionGroupsAreCollidable(self.CollisionGroup, other.CollisionGroup)
	end,
	Resize = function(self, face, delta)
		local name = typeof(face) == "EnumItem" and face.Name or tostring(face)
		local normal = Vector3.FromNormalId(name)
		local axis = Vector3.new(math.abs(normal.X), math.abs(normal.Y), math.abs(normal.Z))
		local size = self.Size + axis * delta
		if size.X < 0 or size.Y < 0 or size.Z < 0 then
			return false
		end
		local cf = self.CFrame
		self.Size = size
		self.CFrame = cf * CFrame.new(normal * (delta / 2))
		return true
	end,
})
add(getters, "BasePart", {
	CurrentPhysicalProperties = function(self)
		local custom = self.CustomPhysicalProperties
		if custom then
			return custom
		end
		return PhysicalProperties.new(self.Material)
	end,
	ExtentsCFrame = function(self)
		return self.CFrame
	end,
})

add(methods, "Terrain", {
	ReadVoxelChannels = function(self, region, resolution, ids)
		local materials, occupancy = self:ReadVoxels(region, resolution)
		local size = materials.Size
		local out = { Size = size }
		local function each(f)
			local t = {}
			for x = 1, size.X do
				t[x] = {}
				for y = 1, size.Y do
					t[x][y] = {}
					for z = 1, size.Z do
						t[x][y][z] = f(materials[x][y][z], occupancy[x][y][z])
					end
				end
			end
			return t
		end
		for _, id in ipairs(ids or {}) do
			if id == "SolidMaterial" then
				out.SolidMaterial = each(function(m)
					return m == Enum.Material.Water and Enum.Material.Air or m
				end)
			elseif id == "SolidOccupancy" then
				out.SolidOccupancy = each(function(m, o)
					return m == Enum.Material.Water and 0 or o
				end)
			elseif id == "LiquidOccupancy" then
				out.LiquidOccupancy = each(function(m, o)
					return m == Enum.Material.Water and o or 0
				end)
			end
		end
		return out
	end,
	WriteVoxelChannels = function(self, region, resolution, channels)
		local solid = channels.SolidMaterial
		local occupancy = channels.SolidOccupancy
		local liquid = channels.LiquidOccupancy
		local base = solid or liquid
		if not base then
			return
		end
		local materials, amounts = {}, {}
		for x, plane in ipairs(base) do
			materials[x], amounts[x] = {}, {}
			for y, row in ipairs(plane) do
				materials[x][y], amounts[x][y] = {}, {}
				for z in ipairs(row) do
					local m = solid and solid[x][y][z] or Enum.Material.Air
					local o = occupancy and occupancy[x][y][z] or (m ~= Enum.Material.Air and 1 or 0)
					local w = liquid and liquid[x][y][z] or 0
					if (m == Enum.Material.Air or o <= 0) and w > 0 then
						m, o = Enum.Material.Water, w
					end
					materials[x][y][z], amounts[x][y][z] = m, o
				end
			end
		end
		self:WriteVoxels(region, resolution, materials, amounts)
	end,
})

add(methods, "Instance", {
	children = function(self)
		return self:GetChildren()
	end,
	getChildren = function(self)
		return self:GetChildren()
	end,
	clone = function(self)
		return self:Clone()
	end,
	destroy = function(self)
		self:Destroy()
	end,
	Remove = function(self)
		self.Parent = nil
	end,
	remove = function(self)
		self.Parent = nil
	end,
	isA = function(self, name)
		return self:IsA(name)
	end,
	findFirstChild = function(self, name, recursive)
		return self:FindFirstChild(name, recursive)
	end,
	isDescendantOf = function(self, other)
		return self:IsDescendantOf(other)
	end,
	GetActor = get_actor,
})
add(methods, "Model", {
	GetModelSize = function(self)
		return self:GetExtentsSize()
	end,
	move = function(self, at)
		self:MoveTo(at)
	end,
	moveTo = function(self, at)
		self:MoveTo(at)
	end,
})
add(methods, "BasePart", {
	getMass = function(self)
		return self:GetMass()
	end,
})

local function axis_setter(primary)
	return function(self, v)
		local cf = self.CFrame
		local x, y = cf.XVector, cf.YVector
		if primary then
			x = v.Unit
		else
			y = v.Unit
		end
		local z = x:Cross(y)
		if z.Magnitude < 1e-6 then
			return
		end
		z = z.Unit
		y = z:Cross(x).Unit
		self.CFrame = CFrame.fromMatrix(cf.Position, x, y, z)
	end
end
add(getters, "Attachment", {
	CFrame = function(self)
		local o = self.Orientation
		return CFrame.new(self.Position) * CFrame.fromOrientation(math.rad(o.X), math.rad(o.Y), math.rad(o.Z))
	end,
	Axis = function(self)
		return self.CFrame.XVector
	end,
	SecondaryAxis = function(self)
		return self.CFrame.YVector
	end,
	WorldAxis = function(self)
		local cf = self.WorldCFrame
		return cf and cf.XVector
	end,
	WorldSecondaryAxis = function(self)
		local cf = self.WorldCFrame
		return cf and cf.YVector
	end,
})
local function set_attachment(self, cf)
	local rx, ry, rz = cf:ToOrientation()
	self.Position = cf.Position
	self.Orientation = Vector3.new(math.deg(rx), math.deg(ry), math.deg(rz))
end
local function attachment_parent(self)
	local part = self.Parent
	return part and part:IsA("BasePart") and part.CFrame or CFrame.identity
end
add(setters, "Attachment", {
	CFrame = function(self, v)
		set_attachment(self, v)
	end,
	WorldCFrame = function(self, v)
		set_attachment(self, attachment_parent(self):ToObjectSpace(v))
	end,
	WorldPosition = function(self, v)
		self.Position = attachment_parent(self):PointToObjectSpace(v)
	end,
	WorldOrientation = function(self, v)
		local cf = CFrame.fromOrientation(math.rad(v.X), math.rad(v.Y), math.rad(v.Z))
		set_attachment(self, CFrame.new(self.Position) * (attachment_parent(self).Rotation:Inverse() * cf))
	end,
	Axis = axis_setter(true),
	SecondaryAxis = axis_setter(false),
})
add(methods, "Attachment", {
	GetConstraints = function(self)
		local list = {}
		for _, d in ipairs(top_of(self):GetDescendants()) do
			if d:IsA("Constraint") or d.ClassName == "RigidConstraint" then
				local ok, a0, a1 = pcall(function()
					return d.Attachment0, d.Attachment1
				end)
				if ok and (a0 == self or a1 == self) then
					table.insert(list, d)
				end
			end
		end
		return list
	end,
})

add(methods, "Humanoid", {
	PlayEmote = function()
		return false
	end,
})
plain_signals("Animator", { "AnimationPlayed" })
add(methods, "Animator", {
	StepAnimations = function() end,
	ApplyJointVelocities = function() end,
})
add(methods, "Player", {
	IsInGroupAsync = function(self, id)
		return self:IsInGroup(id)
	end,
	GetRankInGroupAsync = function(self, id)
		return self:GetRankInGroup(id)
	end,
	GetRoleInGroupAsync = function(self, id)
		return self:GetRoleInGroup(id)
	end,
})

-- DragDetector -----------------------------------------------------------------
-- The engine tells L.drag_event where the player's cursor ray is as they
-- press on a part with a DragDetector, move, and let go. Here that becomes
-- motion (the drag style), limited (the Min/Max settings and constraint
-- functions), and applied (the response style): an anchored or Geometric
-- drag moves the object outright, a Physical one asks the engine to pull it
-- (set_drag_goal), a Custom one only updates DragFrame.
-- Both kept by the detector's key: scripts get a new object for it each time.
do
	local drag_fns = {} -- detector key -> functions
	local drags = {} -- detector key -> the drag going on
	local function drag_slot(det)
		local key = L.key_of(det)
		local t = drag_fns[key]
		if not t then
			t = { constraints = {} }
			drag_fns[key] = t
		end
		return t
	end
	local function dprop(det, key, default)
		local ok, v = pcall(function()
			return det[key]
		end)
		if ok and v ~= nil then
			return v
		end
		return default
	end
	local function item_name(v, default)
		if typeof(v) == "EnumItem" then
			return v.Name
		elseif type(v) == "string" then
			return (v:match("([%w_]+)$")) or default
		elseif type(v) == "table" and v.Name then
			return v.Name
		end
		return default
	end
	-- What a drag moves: the detector's part or model.
	local function drag_object(det)
		local p = det.Parent
		if p and (p:IsA("BasePart") or p:IsA("Model")) then
			return p
		end
		return nil
	end
	local function reference_frame(det, start)
		local r = dprop(det, "ReferenceInstance", nil)
		if typeof(r) == "Instance" then
			if r:IsA("Attachment") then
				return r.WorldCFrame, true
			elseif r:IsA("PVInstance") then
				return r:GetPivot(), true
			end
		end
		if start then
			return start, false
		end
		local o = drag_object(det)
		return o and o:GetPivot() or CFrame.new(), false
	end
	local function anchored(o)
		if o:IsA("BasePart") then
			return o.Anchored
		end
		local p = o.PrimaryPart or o:FindFirstChildWhichIsA("BasePart", true)
		return p == nil or p.Anchored
	end
	local function ray_plane(origin, dir, point, normal)
		local d = dir:Dot(normal)
		if math.abs(d) < 1e-4 then
			return nil
		end
		local t = (point - origin):Dot(normal) / d
		if t < 0 then
			return nil
		end
		return origin + dir * t
	end
	-- Where the ray passes closest to the line through `point` along `axis`.
	local function ray_line(origin, dir, point, axis)
		local w = point - origin
		local b = dir:Dot(axis)
		local denom = 1 - b * b
		if denom < 1e-5 then
			return nil
		end
		local d, e = dir:Dot(w), axis:Dot(w)
		local s = (b * d - e) / denom
		return point + axis * s
	end
	local function clamp_axis(v, lo, hi)
		if hi > lo then
			return math.clamp(v, lo, hi)
		end
		return v
	end
	local function signed_angle(a, b, axis)
		return math.atan2(axis:Dot(a:Cross(b)), a:Dot(b))
	end

	-- The motion this ray asks for, as the object's new pivot in the world,
	-- or nil to stay put.
	local function propose(det, d, origin, dir, key)
		local style = item_name(dprop(det, "DragStyle", nil), "TranslatePlane")
		if style == "BestForDevice" then
			style = "TranslatePlaneOrLine"
		end
		if style == "TranslatePlaneOrLine" then
			style = key and "TranslateLine" or "TranslatePlane"
		elseif style == "TranslateLineOrPlane" then
			style = key and "TranslatePlane" or "TranslateLine"
		end
		if style == "Scriptable" then
			local fn = drag_slot(det).style
			if not fn then
				return nil
			end
			local ok, cf = pcall(fn, Ray.new(origin, dir))
			if ok and typeof(cf) == "CFrame" then
				return cf
			end
			if not ok then
				warn(cf)
			end
			return nil
		end
		local ref = d.ref
		local axis = ref:VectorToWorldSpace(d.axis)
		axis = axis.Magnitude > 1e-6 and axis.Unit or Vector3.yAxis
		if style == "RotateAxis" or style == "RotateTrackball" then
			local centre = ref.Position
			local angle, around
			if style == "RotateAxis" then
				local now = ray_plane(origin, dir, d.hit, axis) or d.last_hit
				d.last_hit = now
				local a = (d.hit - centre) - axis * (d.hit - centre):Dot(axis)
				local b = (now - centre) - axis * (now - centre):Dot(axis)
				if a.Magnitude < 1e-4 or b.Magnitude < 1e-4 then
					return nil
				end
				angle = signed_angle(a, b, axis)
				local lo, hi = dprop(det, "MinDragAngle", 0), dprop(det, "MaxDragAngle", 0)
				angle = math.rad(clamp_axis(math.deg(angle), lo, hi))
				around = axis
			else
				local radius = math.max((d.hit - centre).Magnitude, 0.5)
				local function on_ball(o, r)
					local oc = o - centre
					local b = oc:Dot(r)
					local c = oc:Dot(oc) - radius * radius
					local disc = b * b - c
					if disc >= 0 then
						return o + r * (-b - math.sqrt(disc))
					end
					-- Outside the ball: the nearest point on it.
					local near = o + r * (-b)
					return centre + (near - centre).Unit * radius
				end
				local a = (on_ball(d.origin, d.dir) - centre)
				local b = (on_ball(origin, dir) - centre)
				local cross = a:Cross(b)
				if cross.Magnitude < 1e-6 then
					return d.start
				end
				around = cross.Unit
				angle = signed_angle(a, b, around)
			end
			local turn = CFrame.new(centre) * CFrame.fromAxisAngle(around, angle) * CFrame.new(-centre)
			return turn * d.start
		end
		local now
		if style == "TranslateLine" then
			now = ray_line(origin, dir, d.hit, axis)
		elseif style == "TranslateViewPlane" then
			now = ray_plane(origin, dir, d.hit, -d.dir)
		else
			now = ray_plane(origin, dir, d.hit, axis)
		end
		now = now or d.last_hit
		d.last_hit = now
		local moved = ref:VectorToObjectSpace(now - d.hit)
		local lo = dprop(det, "MinDragTranslation", Vector3.zero)
		local hi = dprop(det, "MaxDragTranslation", Vector3.zero)
		moved = Vector3.new(clamp_axis(moved.X, lo.X, hi.X), clamp_axis(moved.Y, lo.Y, hi.Y), clamp_axis(moved.Z, lo.Z, hi.Z))
		return CFrame.new(ref:VectorToWorldSpace(moved)) * d.start
	end

	local function apply_drag(det, d, pivot)
		local ref = d.ref
		-- DragFrame: the pivot in the reference frame (the start's, without a
		-- ReferenceInstance), through the game's constraint functions.
		local frame = ref:ToObjectSpace(pivot)
		local list = {}
		for _, c in drag_slot(det).constraints do
			table.insert(list, c)
		end
		table.sort(list, function(a, b)
			return a.priority > b.priority
		end)
		for _, c in list do
			local ok, out = pcall(c.fn, frame)
			if ok and typeof(out) == "CFrame" then
				frame = out
			elseif not ok then
				warn(out)
			end
		end
		pcall(function()
			det.DragFrame = frame
		end)
		pivot = ref * frame
		local response = item_name(dprop(det, "ResponseStyle", nil), "Physical")
		local o = d.object
		if response == "Custom" or not o or not o.Parent then
			return
		end
		if response == "Geometric" or anchored(o) then
			o:PivotTo(pivot)
			return
		end
		-- Physical: pull the clicked part's grip point to where the motion
		-- takes it; turn it too for the turning styles.
		local part = d.part
		local goal = pivot * d.start:ToObjectSpace(d.part_start)
		local grip = d.grip
		if dprop(det, "ApplyAtCenterOfMass", false) or d.turns then
			grip = Vector3.zero
		end
		local target = goal * grip
		local rx, ry, rz = goal:ToOrientation()
		L.set_drag_goal(
			det,
			part,
			grip,
			target,
			d.turns,
			Vector3.new(math.deg(rx), math.deg(ry), math.deg(rz)),
			dprop(det, "Responsiveness", 10),
			dprop(det, "MaxForce", 10000000),
			dprop(det, "MaxTorque", 10000)
		)
	end

	local function may_drag(det, player, part)
		if not dprop(det, "Enabled", true) then
			return false
		end
		local policy = item_name(dprop(det, "PermissionPolicy", nil), "Everybody")
		if policy == "Nobody" then
			return false
		elseif policy == "Scriptable" then
			local fn = drag_slot(det).permission
			if fn then
				local ok, yes = pcall(fn, player, part)
				return ok and yes == true
			end
		end
		local reach = dprop(det, "MaxActivationDistance", 32)
		local char = player and player.Character
		local root = char and char:FindFirstChild("HumanoidRootPart")
		if root and part and (root.Position - part.Position).Magnitude - part.Size.Magnitude / 2 > reach then
			return false
		end
		return true
	end

	-- One step of a drag: phase "start", "move" or "end". `moves` is false in
	-- script VMs other than the main one, which only hear the events.
	function L.drag_event(det, player, phase, part, hit, origin, dir, key, moves)
		if phase == "start" then
			if drags[L.key_of(det)] then
				return
			end
			local o = drag_object(det)
			if not o or not may_drag(det, player, part) then
				return
			end
			local start = o:GetPivot()
			local ref = reference_frame(det, start)
			local style = item_name(dprop(det, "DragStyle", nil), "TranslatePlane")
			local d = {
				detector = det,
				player = player,
				object = o,
				part = part,
				start = start,
				part_start = part.CFrame,
				ref = ref,
				axis = dprop(det, "Axis", Vector3.yAxis),
				hit = hit,
				last_hit = hit,
				origin = origin,
				dir = dir,
				grip = part.CFrame:PointToObjectSpace(hit),
				turns = style == "RotateAxis" or style == "RotateTrackball" or style == "Scriptable",
			}
			drags[L.key_of(det)] = d
			local view = CFrame.lookAt(origin, origin + dir)
			pcall(function()
				det.DragFrame = ref:ToObjectSpace(start)
			end)
			det.DragStart:Fire(player, Ray.new(origin, dir), view, CFrame.new(hit), part, nil, key)
			if moves then
				apply_drag(det, d, start)
			end
		elseif phase == "move" then
			local d = drags[L.key_of(det)]
			if not d or d.player ~= player then
				return
			end
			if not dprop(det, "Enabled", true) then
				L.drag_event(det, player, "end", part, hit, origin, dir, key, moves)
				return
			end
			-- With a ReferenceInstance the frame follows it as it moves.
			local ref, given = reference_frame(det, d.start)
			if given then
				d.ref = ref
			end
			det.DragContinue:Fire(player, Ray.new(origin, dir), CFrame.lookAt(origin, origin + dir), nil, key)
			if moves then
				local pivot = propose(det, d, origin, dir, key)
				if pivot then
					apply_drag(det, d, pivot)
				end
			end
		else
			local d = drags[L.key_of(det)]
			if not d or d.player ~= player then
				return
			end
			drags[L.key_of(det)] = nil
			L.clear_drag_goal(det)
			det.DragEnd:Fire(player)
		end
	end

	-- A player who leaves lets go of what they held.
	function L.drag_player_left(player)
		for key, d in drags do
			if d.player == player then
				local det = d.detector
				drags[key] = nil
				L.clear_drag_goal(det)
				pcall(function()
					det.DragEnd:Fire(player)
				end)
			end
		end
	end

	plain_signals("DragDetector", { "DragStart", "DragContinue", "DragEnd" })
	add(methods, "DragDetector", {
		SetDragStyleFunction = function(self, fn)
			drag_slot(self).style = fn
		end,
		SetPermissionPolicyFunction = function(self, fn)
			drag_slot(self).permission = fn
		end,
		AddConstraintFunction = function(self, priority, fn)
			local list = drag_slot(self).constraints
			local entry = { priority = tonumber(priority) or 0, fn = fn }
			list[entry] = entry
			local conn = { Connected = true }
			function conn.Disconnect()
				conn.Connected = false
				list[entry] = nil
			end
			conn.disconnect = conn.Disconnect
			return conn
		end,
		RemoveConstraintFunction = function(self, fn)
			local list = drag_slot(self).constraints
			for k, e in list do
				if e.fn == fn then
					list[k] = nil
				end
			end
		end,
		GetReferenceFrame = function(self)
			local d = drags[L.key_of(self)]
			if d then
				return d.ref
			end
			return (reference_frame(self, nil))
		end,
		RestartDrag = function(self)
			local d = drags[L.key_of(self)]
			if d and d.object then
				d.start = d.object:GetPivot()
				d.part_start = d.part.CFrame
				d.hit = d.last_hit
				d.ref = reference_frame(self, d.start)
				d.axis = dprop(self, "Axis", Vector3.yAxis)
			end
		end,
	})
end

add(methods, "MeshPart", {
	ApplyMesh = function(self, from)
		if typeof(from) == "Instance" then
			pcall(function()
				self.MeshId = from.MeshId
			end)
		end
	end,
})
plain_signals("RocketPropulsion", { "ReachedTarget" })
local rockets = {}
local rocket_conn
local function rocket_prop(rocket, key, default)
	local ok, v = pcall(function()
		return rocket[key]
	end)
	if ok and v ~= nil then
		return v
	end
	return default
end
local function step_rockets(dt)
	for rocket, r in rockets do
		local part = rocket.Parent
		if not rocket:IsDescendantOf(workspace) or not (part and part:IsA("BasePart")) or part.Anchored then
			if not rocket:IsDescendantOf(game) then
				rockets[rocket] = nil
			end
			continue
		end
		local target = rocket_prop(rocket, "Target", nil)
		local offset = rocket_prop(rocket, "TargetOffset", Vector3.zero)
		local goal = offset
		if typeof(target) == "Instance" and target:IsA("BasePart") then
			goal = target.Position + offset
		end
		local here = part.Position
		local to = goal - here
		local dist = to.Magnitude
		local radius = rocket_prop(rocket, "TargetRadius", 4)
		if dist <= radius then
			if not r.reached then
				r.reached = true
				rocket.ReachedTarget:Fire()
			end
		else
			r.reached = false
		end
		local max_speed = rocket_prop(rocket, "MaxSpeed", 30)
		local p = rocket_prop(rocket, "ThrustP", 5)
		local want = dist > 1e-3 and to.Unit * math.min(max_speed, dist * p) or Vector3.zero
		local v = part.AssemblyLinearVelocity
		local mass = math.max(part.AssemblyMass, 1e-3)
		local push = rocket_prop(rocket, "MaxThrust", 4000) / mass * dt
		local change = want - v
		change -= Vector3.new(0, -workspace.Gravity * dt, 0)
		if change.Magnitude > push and push > 0 then
			change = change.Unit * push
		end
		part.AssemblyLinearVelocity = v + change
		local cartoon = rocket_prop(rocket, "CartoonFactor", 0.7)
		local face = want.Magnitude > 0.5 and want or (dist > 1e-3 and to or nil)
		if cartoon > 0 and face then
			local look = part.CFrame.LookVector
			local axis = look:Cross(face.Unit)
			local angle = math.asin(math.clamp(axis.Magnitude, 0, 1))
			if look:Dot(face.Unit) < 0 then
				angle = math.pi - angle
			end
			local turn = axis.Magnitude > 1e-4 and axis.Unit * angle * 6 * cartoon or Vector3.zero
			part.AssemblyAngularVelocity = turn
		end
	end
	if next(rockets) == nil and rocket_conn then
		rocket_conn:Disconnect()
		rocket_conn = nil
	end
end
add(methods, "RocketPropulsion", {
	Fire = function(self)
		rockets[self] = rockets[self] or { reached = false }
		if not rocket_conn then
			rocket_conn = service("RunService").Heartbeat:Connect(step_rockets)
		end
	end,
	Abort = function(self)
		rockets[self] = nil
	end,
})
-- Handle adornments: the engine draws them from what's kept here on the
-- instance (the part they follow, their offset, and a wireframe's lines).
add(getters, "PVAdornment", {
	Adornee = function(_, s)
		return s.values.Adornee
	end,
})
add(setters, "PVAdornment", {
	Adornee = function(self, v, s)
		s.values.Adornee = v
		L.keep(self, "playlibre.adornee", if typeof(v) == "Instance" then v else nil)
	end,
})
add(getters, "HandleAdornment", {
	CFrame = function(_, s)
		return s.values.CFrame or CFrame.new()
	end,
})
add(setters, "HandleAdornment", {
	CFrame = function(self, v, s)
		s.values.CFrame = v
		local rx, ry, rz = v:ToOrientation()
		L.keep(self, "playlibre.offset_position", v.Position)
		L.keep(self, "playlibre.offset_orientation", Vector3.new(math.deg(rx), math.deg(ry), math.deg(rz)))
	end,
})
local function keep_lines(self, s)
	local out = {}
	for _, l in ipairs(s.values.__lines or {}) do
		table.insert(out, string.format("%g,%g,%g,%g,%g,%g", l[1].X, l[1].Y, l[1].Z, l[2].X, l[2].Y, l[2].Z))
	end
	L.keep(self, "playlibre.lines", table.concat(out, ";"))
end
local function add_line(self, a, b)
	local s = CURRENT
	s.values.__lines = s.values.__lines or {}
	table.insert(s.values.__lines, { a, b })
	keep_lines(self, s)
end
add(methods, "WireframeHandleAdornment", {
	AddLine = function(self, a, b)
		add_line(self, a, b)
	end,
	AddLines = function(self, points)
		local s = CURRENT
		for i = 1, #points - 1, 2 do
			CURRENT = s
			add_line(self, points[i], points[i + 1])
		end
	end,
	AddPath = function(self, points, loop)
		local s = CURRENT
		for i = 1, #points - 1 do
			CURRENT = s
			add_line(self, points[i], points[i + 1])
		end
		if loop and #points > 2 then
			CURRENT = s
			add_line(self, points[#points], points[1])
		end
	end,
	AddText = NOOP,
	Clear = function(self)
		CURRENT.values.__lines = nil
		L.keep(self, "playlibre.lines", nil)
	end,
})
add(methods, "DataStoreSetOptions", {
	SetMetadata = function(_, t)
		CURRENT.values.__metadata = table.clone(t or {})
	end,
	GetMetadata = function()
		return table.clone(CURRENT.values.__metadata or {})
	end,
})
add(methods, "Workspace", {
	GetPhysicsThrottling = function()
		return 100
	end,
})
-- Web requests (web.rs): checked and queued in Rust, fetched by the app,
-- while the calling script waits. Off until the game's creator turns on
-- "Allow web requests", and only for server scripts.
local WEB_WAIT = 60
local CONTENT_TYPES = {
	ApplicationJson = "application/json",
	ApplicationXml = "application/xml",
	ApplicationUrlEncoded = "application/x-www-form-urlencoded",
	TextPlain = "text/plain",
	TextXml = "text/xml",
}
local CONTENT_TYPE_ORDER = { "ApplicationJson", "ApplicationXml", "ApplicationUrlEncoded", "TextPlain", "TextXml" }
local function content_type(kind)
	if kind == nil then
		return CONTENT_TYPES.ApplicationJson
	end
	local name = typeof(kind) == "EnumItem" and kind.Name
		or type(kind) == "number" and CONTENT_TYPE_ORDER[kind + 1]
		or tostring(kind)
	return CONTENT_TYPES[name] or error("Unable to cast " .. tostring(kind) .. " to HttpContentType", 3)
end
local function header_table(headers, what)
	local list = {}
	if headers == nil then
		return list
	end
	if type(headers) ~= "table" then
		error(what .. " must be a table of headers", 3)
	end
	for k, v in pairs(headers) do
		list[tostring(k)] = tostring(v)
	end
	return list
end
local function web_call(method, url, headers, body)
	if type(url) ~= "string" then
		error("the URL must be a string", 3)
	end
	local ticket, why = L.web_send(method, url, headers, body)
	if not ticket then
		error(why, 0)
	end
	local waited = 0
	while true do
		local answer = L.web_poll(ticket)
		if answer then
			if answer.why then
				-- Where the script called doesn't help with a network error.
				error(answer.why, 0)
			end
			return answer
		end
		if waited > WEB_WAIT then
			error("HttpError: Timedout", 0)
		end
		waited += task.wait()
	end
end
local function web_body(answer)
	if answer.status < 200 or answer.status >= 300 then
		error("HTTP " .. answer.status .. " (" .. answer.message .. ")", 0)
	end
	return answer.body
end
add(getters, "HttpService", {
	HttpEnabled = function()
		return L.web_enabled()
	end,
})
add(setters, "HttpService", {
	HttpEnabled = function()
		error("HttpEnabled can only be changed in the editor: Workspace, game settings, Allow web requests", 3)
	end,
})
add(methods, "HttpService", {
	GetAsync = function(_, url, _nocache, headers)
		return web_body(web_call("GET", url, header_table(headers, "headers")))
	end,
	PostAsync = function(_, url, data, kind, _compress, headers)
		local list = header_table(headers, "headers")
		local has_type = false
		for k in pairs(list) do
			if string.lower(k) == "content-type" then
				has_type = true
			end
		end
		if not has_type then
			list["Content-Type"] = content_type(kind)
		end
		return web_body(web_call("POST", url, list, tostring(data or "")))
	end,
	RequestAsync = function(_, options)
		if type(options) ~= "table" then
			error("RequestAsync expects a table of request options", 2)
		end
		local method = options.Method or "GET"
		if type(method) ~= "string" then
			error("Method must be a string", 2)
		end
		local body = options.Body
		if body ~= nil and type(body) ~= "string" then
			error("Body must be a string", 2)
		end
		local answer = web_call(string.upper(method), options.Url, header_table(options.Headers, "Headers"), body)
		return {
			Success = answer.status >= 200 and answer.status < 300,
			StatusCode = answer.status,
			StatusMessage = answer.message,
			Headers = answer.headers,
			Body = answer.body,
		}
	end,
	GetSecret = function(_, key)
		error("Can't find secret with given key: " .. tostring(key), 2)
	end,
})
add(methods, "PathfindingService", {
	FindPathAsync = function(self, from, to)
		local path = self:CreatePath()
		path:ComputeAsync(from, to)
		return path
	end,
})
SERVICE_EXTRAS.ContextActionService.methods.GetButton = NOOP
SERVICE_EXTRAS.TextService.methods.GetTextBoundsAsync = function(self, params)
	local width = params.Width
	if not width or width <= 0 then
		width = math.huge
	end
	local font = params.Font
	font = font and L.font_text(font)
	local text = params.Text or ""
	if params.RichText then
		text = L.plain_text(text)
	end
	return self:GetTextSize(text, params.Size or 14, font, Vector2.new(width, math.huge))
end
SERVICE_EXTRAS.PhysicsService = {
	methods = {
		GetMaxCollisionGroups = returns(32),
		GetCollisionGroups = function(self)
			local names = {}
			for _, g in ipairs(self:GetRegisteredCollisionGroups()) do
				table.insert(names, g.name or g.Name)
			end
			local out = {}
			for i, a in ipairs(names) do
				local mask = 0
				for j, b in ipairs(names) do
					if self:CollisionGroupsAreCollidable(a, b) then
						mask = bit32.bor(mask, bit32.lshift(1, j - 1))
					end
				end
				table.insert(out, { id = i - 1, mask = mask, name = a })
			end
			return out
		end,
		GetCollisionGroupId = function(self, name)
			for _, g in ipairs(self:GetCollisionGroups()) do
				if g.name == name then
					return g.id
				end
			end
			error("Could not find collision group " .. tostring(name), 2)
		end,
		GetCollisionGroupName = function(self, id)
			for _, g in ipairs(self:GetCollisionGroups()) do
				if g.id == id then
					return g.name
				end
			end
			error("Could not find collision group " .. tostring(id), 2)
		end,
		RenameCollisionGroup = function(self, from, to)
			if from == "Default" or not self:IsCollisionGroupRegistered(from) then
				error("can't rename collision group " .. tostring(from), 2)
			end
			local groups = self:GetRegisteredCollisionGroups()
			self:RegisterCollisionGroup(to)
			for _, g in ipairs(groups) do
				local name = g.name or g.Name
				local other = name == from and to or name
				self:CollisionGroupSetCollidable(to, other, self:CollisionGroupsAreCollidable(from, name))
			end
			for _, d in ipairs(game:GetDescendants()) do
				if d:IsA("BasePart") and d.CollisionGroup == from then
					d.CollisionGroup = to
				end
			end
			self:UnregisterCollisionGroup(from)
		end,
	},
}

do
	-- Joints from surfaces ------------------------------------------------------
	-- MakeJoints joins parts whose faces touch where the surfaces join: Weld
	-- and Glue join anything, Studs join Inlet and Universal, and Universal
	-- joins Universal.

	local FACES = {
		{ "Top", Vector3.new(0, 1, 0) },
		{ "Bottom", Vector3.new(0, -1, 0) },
		{ "Right", Vector3.new(1, 0, 0) },
		{ "Left", Vector3.new(-1, 0, 0) },
		{ "Back", Vector3.new(0, 0, 1) },
		{ "Front", Vector3.new(0, 0, -1) },
	}

	local function surface_of(part, face)
		local ok, v = pcall(function()
			return part[face .. "Surface"]
		end)
		if not ok or v == nil then
			return "Smooth"
		end
		if typeof(v) == "EnumItem" then
			return v.Name
		end
		return string.match(tostring(v), "([^%.]+)$")
	end

	local function surfaces_join(a, b)
		if a == "Weld" or b == "Weld" or a == "Glue" or b == "Glue" then
			return true
		end
		if a == "Studs" then
			return b == "Inlet" or b == "Universal"
		end
		if b == "Studs" then
			return a == "Inlet" or a == "Universal"
		end
		return a == "Universal" and b == "Universal"
	end

	local function face_of(part, i)
		local n = FACES[i][2]
		local cf = part.CFrame
		local half = part.Size / 2
		local center = cf:PointToWorldSpace(Vector3.new(n.X * half.X, n.Y * half.Y, n.Z * half.Z))
		local axes = {}
		for _, ax in ipairs({ Vector3.xAxis, Vector3.yAxis, Vector3.zAxis }) do
			if math.abs(ax:Dot(n)) < 0.5 then
				table.insert(axes, cf:VectorToWorldSpace(ax) * ax:Dot(half))
			end
		end
		return center, cf:VectorToWorldSpace(n), axes
	end

	local function faces_touch(a, i, b, j)
		local ca, na, aa = face_of(a, i)
		local cb, nb, ab = face_of(b, j)
		if na:Dot(nb) > -0.99 then
			return false
		end
		local gap = cb - ca
		if math.abs(gap:Dot(na)) > 0.05 then
			return false
		end
		for _, axis in ipairs({ aa[1], aa[2], ab[1], ab[2] }) do
			if axis.Magnitude > 1e-6 then
				local u = axis.Unit
				local ra = math.abs(aa[1]:Dot(u)) + math.abs(aa[2]:Dot(u))
				local rb = math.abs(ab[1]:Dot(u)) + math.abs(ab[2]:Dot(u))
				if math.abs(gap:Dot(u)) >= ra + rb - 0.01 then
					return false
				end
			end
		end
		return true
	end

	local JOINT_NAMES = { Weld = "Weld", Glue = "Glue", Studs = "Snap", Inlet = "Snap", Universal = "Snap" }

	-- The kind of joint `a` and `b` should have, or nil.
	local function surface_joint(a, b)
		for i = 1, 6 do
			local sa = surface_of(a, FACES[i][1])
			if sa ~= "Smooth" and sa ~= "SmoothNoOutlines" then
				for j = 1, 6 do
					local sb = surface_of(b, FACES[j][1])
					if surfaces_join(sa, sb) and faces_touch(a, i, b, j) then
						return JOINT_NAMES[sa] or JOINT_NAMES[sb] or "Weld"
					end
				end
			else
				for j = 1, 6 do
					local sb = surface_of(b, FACES[j][1])
					if (sb == "Weld" or sb == "Glue") and faces_touch(a, i, b, j) then
						return JOINT_NAMES[sb]
					end
				end
			end
		end
		return nil
	end

	local function joined(a, b)
		for _, j in ipairs(joints_of(a)) do
			local p, q = ends_of(j)
			if (p == a and q == b) or (p == b and q == a) then
				return true
			end
		end
		return false
	end

	local function make_joints(parts)
		local made = {}
		for _, a in ipairs(parts) do
			if a:IsA("BasePart") and not a:IsA("Terrain") then
				local near = workspace:GetPartBoundsInBox(a.CFrame, a.Size + Vector3.one * 0.2)
				for _, b in ipairs(near) do
					if b ~= a and not b:IsA("Terrain") and not joined(a, b) then
						local kind = surface_joint(a, b)
						if kind then
							local w = Instance.new("Weld")
							w.Name = kind
							w.Part0 = a
							w.Part1 = b
							w.C0 = a.CFrame:Inverse() * b.CFrame
							w.C1 = CFrame.new()
							w.Parent = a
							table.insert(made, w)
						end
					end
				end
			end
		end
		return made
	end

	add(methods, "BasePart", {
		MakeJoints = function(self)
			make_joints({ self })
		end,
		GetVelocityAtPosition = function(self, at)
			local root = self.AssemblyRootPart
			local w = root.AssemblyAngularVelocity
			return velocity(root) + w:Cross(at - root.AssemblyCenterOfMass)
		end,
	})
	add(methods, "Model", {
		MakeJoints = function(self)
			local parts = {}
			for _, d in ipairs(self:GetDescendants()) do
				if d:IsA("BasePart") then
					table.insert(parts, d)
				end
			end
			make_joints(parts)
		end,
		ResetOrientationToIdentity = function(self)
			self:PivotTo(CFrame.new(self:GetPivot().Position))
		end,
	})
	local function extents(cf, size)
		local x, y, z = cf.XVector, cf.YVector, cf.ZVector
		local h = size / 2
		return Vector3.new(
			math.abs(x.X) * h.X + math.abs(y.X) * h.Y + math.abs(z.X) * h.Z,
			math.abs(x.Y) * h.X + math.abs(y.Y) * h.Y + math.abs(z.Y) * h.Z,
			math.abs(x.Z) * h.X + math.abs(y.Z) * h.Y + math.abs(z.Z) * h.Z
		) * 2
	end
	add(getters, "BasePart", {
		ExtentsSize = function(self)
			return extents(self.CFrame, self.Size)
		end,
	})
end

do
	-- Localization tables ---------------------------------------------------------

	local function entry_matches(e, key, source, context)
		if key ~= nil and key ~= "" then
			return e.Key == key
		end
		return e.Source == source and (e.Context or "") == (context or "")
	end

	local function find_entry(list, key, source, context)
		for i, e in ipairs(list) do
			if entry_matches(e, key, source, context) then
				return e, i
			end
		end
		return nil
	end

	local function copy_entry(e)
		local values = {}
		for k, v in pairs(type(e.Values) == "table" and e.Values or {}) do
			values[tostring(k)] = tostring(v)
		end
		return {
			Key = e.Key and tostring(e.Key) or "",
			Source = e.Source and tostring(e.Source) or "",
			Context = e.Context and tostring(e.Context) or "",
			Example = e.Example and tostring(e.Example) or "",
			Values = values,
		}
	end

	local function entry_list(s)
		s.values.__entries = s.values.__entries or {}
		return s.values.__entries
	end

	local function value_for(e, locale)
		locale = string.lower(locale)
		local lang = string.match(locale, "^(%a+)")
		local near
		for k, v in pairs(e.Values) do
			local l = string.lower(k)
			if l == locale then
				return v
			end
			if not near and string.match(l, "^(%a+)") == lang then
				near = v
			end
		end
		return near
	end

	local function new_translator(locale, tables)
		locale = tostring(locale or "en-us")
		local function entries()
			local out = {}
			for _, t in ipairs(tables()) do
				for _, e in ipairs(t:GetEntries()) do
					table.insert(out, e)
				end
			end
			return out
		end
		local tr = { LocaleId = locale }
		function tr.Translate(_, context, text)
			text = tostring(text)
			local path = typeof(context) == "Instance" and context:GetFullName() or ""
			local any
			for _, e in ipairs(entries()) do
				if e.Source == text then
					local v = value_for(e, locale)
					if v then
						if e.Context ~= "" and string.find(path, e.Context, 1, true) then
							return v
						end
						if e.Context == "" or not any then
							any = v
						end
					end
				end
			end
			return any or text
		end
		local function format(text, args)
			args = args or {}
			return (string.gsub(text, "{([^{}]+)}", function(name)
				name = string.match(name, "^([^:]+)")
				local v = args[tonumber(name) or name]
				if v == nil then
					return nil
				end
				return tostring(v)
			end))
		end
		function tr.FormatByKey(_, key, args)
			for _, e in ipairs(entries()) do
				if e.Key == key then
					return format(value_for(e, locale) or e.Source, args)
				end
			end
			error("no localization entry with the key " .. tostring(key), 2)
		end
		function tr.RobloxOnlyTranslate(self, context, text)
			return self:Translate(context, text)
		end
		return tr
	end

	local function all_tables()
		local out = {}
		for _, d in ipairs(game:GetDescendants()) do
			if d.ClassName == "LocalizationTable" then
				table.insert(out, d)
			end
		end
		return out
	end

	add(methods, "LocalizationTable", {
		GetEntries = function()
			local out = {}
			for _, e in ipairs(entry_list(CURRENT)) do
				table.insert(out, copy_entry(e))
			end
			return out
		end,
		SetEntries = function(_, entries)
			if type(entries) ~= "table" then
				error("SetEntries expects a list of entries", 2)
			end
			local list = {}
			for _, e in ipairs(entries) do
				table.insert(list, copy_entry(e))
			end
			CURRENT.values.__entries = list
		end,
		GetContents = function()
			return service("HttpService"):JSONEncode(entry_list(CURRENT))
		end,
		SetContents = function(_, json)
			local list = {}
			for _, e in ipairs(service("HttpService"):JSONDecode(json)) do
				table.insert(list, copy_entry(e))
			end
			CURRENT.values.__entries = list
		end,
		GetEntry = function(_, key)
			local e = find_entry(entry_list(CURRENT), key)
			return e and copy_entry(e)
		end,
		SetEntryValue = function(_, key, source, context, locale, text)
			local list = entry_list(CURRENT)
			local e = find_entry(list, key, source, context)
			if not e then
				e = copy_entry({ Key = key, Source = source, Context = context })
				table.insert(list, e)
			end
			e.Values[tostring(locale)] = tostring(text)
		end,
		RemoveEntry = function(_, key, source, context)
			local list = entry_list(CURRENT)
			local _, i = find_entry(list, key, source, context)
			if i then
				table.remove(list, i)
			end
		end,
		RemoveEntryValue = function(_, key, source, context, locale)
			local e = find_entry(entry_list(CURRENT), key, source, context)
			if e then
				e.Values[tostring(locale)] = nil
			end
		end,
		SetEntryKey = function(_, key, source, context, new)
			local e = find_entry(entry_list(CURRENT), key, source, context)
			if e then
				e.Key = tostring(new)
			end
		end,
		SetEntrySource = function(_, key, source, context, new)
			local e = find_entry(entry_list(CURRENT), key, source, context)
			if e then
				e.Source = tostring(new)
			end
		end,
		SetEntryContext = function(_, key, source, context, new)
			local e = find_entry(entry_list(CURRENT), key, source, context)
			if e then
				e.Context = tostring(new)
			end
		end,
		SetEntryExample = function(_, key, source, context, example)
			local e = find_entry(entry_list(CURRENT), key, source, context)
			if e then
				e.Example = tostring(example)
			end
		end,
		GetTranslator = function(self, locale)
			return new_translator(locale, function()
				return { self }
			end)
		end,
	})
	add(props, "LocalizationTable", { SourceLocaleId = "en-us" })
	SERVICES.LocalizationService.methods = {
		GetTranslatorForPlayerAsync = function(_, player)
			return new_translator(player and player.LocaleId or "en-us", all_tables)
		end,
		GetTranslatorForPlayer = function(_, player)
			return new_translator(player and player.LocaleId or "en-us", all_tables)
		end,
		GetTranslatorForLocaleAsync = function(_, locale)
			return new_translator(locale, all_tables)
		end,
		GetCountryRegionForPlayerAsync = function()
			return "US"
		end,
		GetTableEntries = function(_, within)
			local out = {}
			for _, t in ipairs(all_tables()) do
				if typeof(within) ~= "Instance" or t == within or t:IsDescendantOf(within) then
					for _, e in ipairs(t:GetEntries()) do
						table.insert(out, e)
					end
				end
			end
			return out
		end,
		GetCorescriptLocalizations = function()
			return {}
		end,
	}
end

do
	-- Worlds of their own ---------------------------------------------------------
	-- A WorldModel's parts aren't in the workspace's physics: queries on it go
	-- over its parts' boxes here.

	local function obb_overlap(ca, sa, cb, sb)
		local A = { ca.XVector, ca.YVector, ca.ZVector }
		local B = { cb.XVector, cb.YVector, cb.ZVector }
		local ea = { sa.X / 2, sa.Y / 2, sa.Z / 2 }
		local eb = { sb.X / 2, sb.Y / 2, sb.Z / 2 }
		local t = cb.Position - ca.Position
		local axes = { A[1], A[2], A[3], B[1], B[2], B[3] }
		for i = 1, 3 do
			for j = 1, 3 do
				local c = A[i]:Cross(B[j])
				if c.Magnitude > 1e-6 then
					table.insert(axes, c.Unit)
				end
			end
		end
		for _, l in ipairs(axes) do
			local ra = ea[1] * math.abs(A[1]:Dot(l)) + ea[2] * math.abs(A[2]:Dot(l)) + ea[3] * math.abs(A[3]:Dot(l))
			local rb = eb[1] * math.abs(B[1]:Dot(l)) + eb[2] * math.abs(B[2]:Dot(l)) + eb[3] * math.abs(B[3]:Dot(l))
			if math.abs(t:Dot(l)) > ra + rb then
				return false
			end
		end
		return true
	end

	-- Where a ray from `origin` along `dir` enters `part`'s box, as a share of
	-- `dir`, and the face's normal.
	local function ray_box(origin, dir, part)
		local cf = part.CFrame
		local o = cf:PointToObjectSpace(origin)
		local d = cf:VectorToObjectSpace(dir)
		local h = part.Size / 2
		local near, far, normal = -math.huge, math.huge, nil
		local units = { X = Vector3.xAxis, Y = Vector3.yAxis, Z = Vector3.zAxis }
		for _, ax in ipairs({ "X", "Y", "Z" }) do
			local oo, dd, hh = o[ax], d[ax], h[ax]
			if math.abs(dd) < 1e-12 then
				if oo < -hh or oo > hh then
					return nil
				end
			else
				local t1, t2 = (-hh - oo) / dd, (hh - oo) / dd
				if t1 > t2 then
					t1, t2 = t2, t1
				end
				if t1 > near then
					near = t1
					normal = units[ax] * (dd > 0 and -1 or 1)
				end
				far = math.min(far, t2)
				if near > far then
					return nil
				end
			end
		end
		if near < 0 or near > 1 or not normal then
			return nil
		end
		return near, cf:VectorToWorldSpace(normal)
	end

	local function listed(part, list)
		for _, f in ipairs(list) do
			if part == f or part:IsDescendantOf(f) then
				return true
			end
		end
		return false
	end

	local function world_parts(model, params)
		local list = params and params.FilterDescendantsInstances or {}
		local include = params and params.FilterType == Enum.RaycastFilterType.Include
		local out = {}
		for _, d in ipairs(model:GetDescendants()) do
			if d:IsA("BasePart") and d.CanQuery ~= false and listed(d, list) == (include == true) then
				table.insert(out, d)
			end
		end
		return out
	end

	local function world_raycast(model, origin, dir, params)
		local best, best_t, best_n
		for _, p in ipairs(world_parts(model, params)) do
			local t, n = ray_box(origin, dir, p)
			if t and (not best_t or t < best_t) then
				best, best_t, best_n = p, t, n
			end
		end
		if not best then
			return nil
		end
		return {
			Instance = best,
			Position = origin + dir * best_t,
			Normal = best_n,
			Distance = dir.Magnitude * best_t,
			Material = best.Material,
		}
	end

	local function world_overlap(model, cf, size, params, skip)
		local out = {}
		for _, p in ipairs(world_parts(model, params)) do
			if p ~= skip and obb_overlap(cf, size, p.CFrame, p.Size) then
				table.insert(out, p)
			end
		end
		return out
	end

	add(methods, "WorldModel", {
		Raycast = function(self, origin, dir, params)
			return world_raycast(self, origin, dir, params)
		end,
		GetPartBoundsInBox = function(self, cf, size, params)
			return world_overlap(self, cf, size, params)
		end,
		GetPartBoundsInRadius = function(self, at, radius, params)
			local out = {}
			for _, p in ipairs(world_parts(self, params)) do
				local o = p.CFrame:PointToObjectSpace(at)
				local h = p.Size / 2
				local near = Vector3.new(math.clamp(o.X, -h.X, h.X), math.clamp(o.Y, -h.Y, h.Y), math.clamp(o.Z, -h.Z, h.Z))
				if (near - o).Magnitude <= radius then
					table.insert(out, p)
				end
			end
			return out
		end,
		GetPartsInPart = function(self, part, params)
			return world_overlap(self, part.CFrame, part.Size, params, part)
		end,
	})
end

-- Cameras ---------------------------------------------------------------------

local function orbit(camera, yaw, pitch)
	local focus = camera.Focus.Position
	local offset = camera.CFrame.Position - focus
	local turned = CFrame.Angles(0, yaw, 0) * offset
	local right = turned:Cross(Vector3.yAxis)
	if pitch ~= 0 and right.Magnitude > 1e-6 then
		turned = CFrame.fromAxisAngle(right.Unit, pitch) * turned
	end
	camera.CFrame = CFrame.lookAt(focus + turned, focus)
end

add(methods, "Camera", {
	GetRoll = function(self)
		local _, _, roll = self.CFrame:ToEulerAnglesYXZ()
		return roll
	end,
	SetRoll = function(self, roll)
		local x, y = self.CFrame:ToEulerAnglesYXZ()
		self.CFrame = CFrame.new(self.CFrame.Position) * CFrame.fromEulerAnglesYXZ(x, y, roll)
	end,
	GetPartsObscuringTarget = function(self, points, ignore)
		local out, seen = {}, {}
		local from = self.CFrame.Position
		local skip = table.clone(ignore or {})
		for _, point in ipairs(points or {}) do
			for _ = 1, 32 do
				local params = RaycastParams.new()
				params.FilterDescendantsInstances = skip
				local hit = workspace:Raycast(from, point - from, params)
				if not hit or (hit.Position - point).Magnitude < 1e-3 then
					break
				end
				if not seen[hit.Instance] then
					seen[hit.Instance] = true
					table.insert(out, hit.Instance)
				end
				table.insert(skip, hit.Instance)
			end
		end
		return out
	end,
	Zoom = function(self, distance)
		local cf = self.CFrame
		local focus = self.Focus.Position
		local gap = (focus - cf.Position).Magnitude
		local step = math.min(distance, gap - 0.5)
		self.CFrame = cf + cf.LookVector * step
		return true
	end,
	ZoomToExtents = function(self, cf, size)
		local radius = size.Magnitude / 2
		local distance = radius / math.tan(math.rad(self.FieldOfView) / 2)
		local look = self.CFrame.LookVector
		self.CFrame = CFrame.lookAt(cf.Position - look * distance, cf.Position)
		self.Focus = cf
	end,
	PanUnits = function(self, units)
		orbit(self, math.rad(45) * units, 0)
	end,
	TiltUnits = function(self, units)
		orbit(self, 0, math.rad(10) * units)
		return true
	end,
})

do
	-- Page layouts ----------------------------------------------------------------

	local function pages_of(layout)
		local parent = layout.Parent
		local list = {}
		if not parent then
			return list
		end
		for _, c in ipairs(parent:GetChildren()) do
			if c:IsA("GuiObject") then
				table.insert(list, c)
			end
		end
		local by_name = tostring(layout.SortOrder) == "Enum.SortOrder.Name"
		table.sort(list, function(a, b)
			if not by_name and a.LayoutOrder ~= b.LayoutOrder then
				return a.LayoutOrder < b.LayoutOrder
			end
			return a.Name < b.Name
		end)
		return list
	end

	local function show_page(layout, s, index)
		local list = pages_of(layout)
		if #list == 0 then
			return
		end
		local circular = layout.Circular == true
		if circular then
			index = (index - 1) % #list + 1
		else
			index = math.clamp(index, 1, #list)
		end
		local old_index = s.values.__page and table.find(list, s.values.__page)
		local old = old_index and list[old_index]
		local new = list[index]
		s.values.__page = new
		s.values.__turn = (s.values.__turn or 0) + 1
		local turn = s.values.__turn
		local from = s.values.__at or (old_index or 1) - 1
		local to = index - 1
		local time = tonumber(layout.TweenTime) or 1
		if layout.Animated == false or time <= 0 or from == to then
			s.values.__at = to
			L.set_page_at(layout, to)
		else
			local style = Enum.EasingStyle[string.match(tostring(layout.EasingStyle), "[^.]+$")] or Enum.EasingStyle.Back
			local direction = Enum.EasingDirection[string.match(tostring(layout.EasingDirection), "[^.]+$")]
				or Enum.EasingDirection.Out
			local tweens = game:GetService("TweenService")
			task.spawn(function()
				local elapsed = 0
				while s.values.__turn == turn do
					local t = math.min(elapsed / time, 1)
					local at = from + (to - from) * tweens:GetValue(t, style, direction)
					s.values.__at = at
					L.set_page_at(layout, at)
					if t >= 1 then
						break
					end
					elapsed += task.wait()
				end
			end)
		end
		if old ~= new then
			local sig = s.signals
			if old and sig.PageLeave then
				sig.PageLeave:Fire(old)
			end
			if sig.PageEnter then
				sig.PageEnter:Fire(new)
			end
			if sig.Stopped then
				sig.Stopped:Fire(new)
			end
			L.fire_changed(s.key_id, "CurrentPage")
		end
	end

	local function page_index(layout, s)
		local list = pages_of(layout)
		return table.find(list, s.values.__page) or 1, list
	end

	add(props, "UIPageLayout", {
		Animated = true,
		Circular = false,
		EasingDirection = "EasingDirection.Out",
		EasingStyle = "EasingStyle.Back",
		Padding = UDim.new(0, 0),
		TweenTime = 1,
		GamepadInputEnabled = true,
		ScrollWheelInputEnabled = true,
		TouchInputEnabled = true,
	})
	add(getters, "UIPageLayout", {
		CurrentPage = function(self, s)
			local i, list = page_index(self, s)
			return list[i]
		end,
	})
	add(methods, "UIPageLayout", {
		Next = function(self)
			local s = CURRENT
			show_page(self, s, page_index(self, s) + 1)
		end,
		Previous = function(self)
			local s = CURRENT
			show_page(self, s, page_index(self, s) - 1)
		end,
		JumpTo = function(self, page)
			local s = CURRENT
			local i = table.find(pages_of(self), page)
			if i then
				show_page(self, s, i)
			end
		end,
		JumpToIndex = function(self, index)
			show_page(self, CURRENT, index + 1)
		end,
	})
end

-- Paths -----------------------------------------------------------------------

add(methods, "Path", {
	CheckOcclusionAsync = function(self, start)
		local points = self:GetWaypoints()
		local lift = Vector3.new(0, 1, 0)
		for i = math.max(start or 1, 1), #points - 1 do
			local a, b = points[i].Position + lift, points[i + 1].Position + lift
			local hit = workspace:Raycast(a, b - a)
			if hit and hit.Instance.CanCollide then
				return i
			end
		end
		return -1
	end,
})

do
	-- Styles ----------------------------------------------------------------------

	(function()
		local STYLE_PROPS, STYLE_MOVES, QUERY = "\1style:", "\1style~:", "\1query:"
		local rule_order = {}
		local gui_states = {}
		local styled = {}
		local phantoms = {}
		local styled_watch = {}
		local class_defaults = {}
		local selectors = {}
		local isa_cache = {}

		local function isa(class, obj, other)
			local c = isa_cache[class]
			if not c then
				c = {}
				isa_cache[class] = c
			end
			local v = c[other]
			if v == nil then
				v = obj:IsA(other)
				c[other] = v
			end
			return v
		end

		local function default_of(class, prop)
			local d = class_defaults[class]
			if not d then
				d = {}
				class_defaults[class] = d
				local ok, made = pcall(Instance.new, class)
				d[NIL] = ok and made or false
			end
			local v = d[prop]
			if v == nil then
				v = NIL
				local made = d[NIL]
				if made then
					local ok, got = pcall(function()
						return made[prop]
					end)
					if ok and got ~= nil then
						v = got
					end
				end
				d[prop] = v
			end
			if v == NIL then
				return nil
			end
			return v
		end

		local function word(text, i)
			local s, e = string.find(text, "^[%w_%-]+", i)
			if not s then
				return nil, i
			end
			return string.sub(text, s, e), e + 1
		end

		local function parse_selector(text)
			local chains = {}
			local chain, compound = {}, nil
			local comb = nil
			local i, n = 1, #text
			local function start()
				if not compound or compound.phantom_open then
					compound = { tags = {}, states = {}, queries = {} }
					table.insert(chain, { comb = comb, c = compound })
					comb = nil
				end
				return compound
			end
			local function finish()
				if #chain == 0 then
					error("empty selector")
				end
				if comb then
					error("selector ends with " .. comb)
				end
				table.insert(chains, chain)
				chain, compound, comb = {}, nil, nil
			end
			while i <= n do
				local ch = string.sub(text, i, i)
				if string.match(ch, "%s") then
					i += 1
					if compound and not chain.phantom then
						local rest = string.match(text, "^%s*(.)", i)
						if rest and rest ~= ">" and rest ~= "," then
							comb = comb or ">>"
							compound = nil
						end
					end
				elseif string.sub(text, i, i + 1) == ">>" then
					if chain.phantom then
						error("nothing can follow ::" .. chain.phantom.class)
					end
					comb, compound = ">>", nil
					i += 2
				elseif ch == ">" then
					if chain.phantom then
						error("nothing can follow ::" .. chain.phantom.class)
					end
					comb, compound = ">", nil
					i += 1
				elseif ch == "," then
					finish()
					i += 1
				elseif string.sub(text, i, i + 1) == "::" then
					if chain.phantom then
						error("only one :: per selector")
					end
					local class
					class, i = word(text, i + 2)
					if not class then
						error("expected a class after ::")
					end
					if #chain == 0 then
						start()
					end
					chain.phantom = { class = class, tags = {}, states = {}, queries = {} }
					compound = chain.phantom
					comb = nil
				elseif ch == "." or ch == "#" or ch == ":" or ch == "@" then
					local name
					name, i = word(text, i + 1)
					if not name then
						error("expected a name after " .. ch)
					end
					local c = compound or start()
					if ch == "." then
						table.insert(c.tags, name)
					elseif ch == "#" then
						c.name = name
					elseif ch == ":" then
						table.insert(c.states, name)
					else
						table.insert(c.queries, name)
					end
				elseif ch == "*" then
					start()
					i += 1
				else
					local name
					name, i = word(text, i)
					if not name then
						error("unexpected " .. ch)
					end
					if compound and compound.class then
						error("unexpected " .. name)
					end
					local c = compound or start()
					if chain.phantom and c == chain.phantom then
						error("unexpected " .. name)
					end
					c.class = name
				end
			end
			finish()
			return chains
		end

		local function selector(text)
			local got = selectors[text]
			if got == nil then
				local ok, chains = pcall(parse_selector, text)
				if ok then
					got = chains
				else
					got = tostring(chains):gsub("^.-:%d+: ", "")
				end
				selectors[text] = got
			end
			return got
		end

		local function split_list(text)
			local out = {}
			for part in string.gmatch(text, "[^,]+") do
				part = string.match(part, "^%s*(.-)%s*$")
				if part ~= "" then
					table.insert(out, part)
				end
			end
			return out
		end

		local function nest(parent, child)
			if parent == nil or parent == "" then
				return child
			end
			local out = {}
			for _, p in ipairs(split_list(parent)) do
				for _, c in ipairs(split_list(child)) do
					if string.find(c, "&", 1, true) then
						table.insert(out, (string.gsub(c, "&", function()
							return p
						end)))
					elseif string.match(c, "^[>]") then
						table.insert(out, p .. " " .. c)
					elseif string.match(c, "^[:%.#@]") then
						table.insert(out, p .. c)
					else
						table.insert(out, p .. " >> " .. c)
					end
				end
			end
			return table.concat(out, ", ")
		end

		local function input_kind()
			local uis = service("UserInputService")
			if uis.GamepadEnabled and not uis.KeyboardEnabled and not uis.TouchEnabled then
				return "Gamepad"
			elseif uis.TouchEnabled and not uis.KeyboardEnabled then
				return "Touch"
			end
			return "KeyboardAndMouse"
		end

		local function display_size()
			local v = viewport()
			local short = math.min(v.X, v.Y)
			if short < 500 then
				return "Small"
			elseif short < 900 then
				return "Medium"
			end
			return "Large"
		end

		local function item_name(v)
			if typeof(v) == "EnumItem" then
				return v.Name
			end
			return tostring(v)
		end

		local BUILT_IN_QUERIES = {
			ReducedMotionEnabledFalse = function()
				return true
			end,
			ReducedMotionEnabledTrue = function()
				return false
			end,
			PreferredTextSizeMedium = function()
				return true
			end,
			PreferredTextSizeLarge = function()
				return false
			end,
			PreferredTextSizeLarger = function()
				return false
			end,
			PreferredTextSizeLargest = function()
				return false
			end,
		}
		for _, kind in ipairs({ "Gamepad", "KeyboardAndMouse", "Touch" }) do
			BUILT_IN_QUERIES["PreferredInput" .. kind] = function()
				return input_kind() == kind
			end
		end
		for _, size in ipairs({ "Small", "Medium", "Large" }) do
			BUILT_IN_QUERIES["ViewportDisplaySize" .. size] = function()
				return display_size() == size
			end
		end

		local function query_active(q)
			local conditions = L.style_values(q, QUERY)
			local parent = q.Parent
			local size
			local function parent_size()
				if size == nil then
					local ok, s = pcall(function()
						return parent.AbsoluteSize
					end)
					size = ok and typeof(s) == "Vector2" and s or viewport()
				end
				return size
			end
			for name, v in pairs(conditions) do
				if name == "MinSize" then
					local s = parent_size()
					if s.X < v.X or s.Y < v.Y then
						return false
					end
				elseif name == "MaxSize" then
					local s = parent_size()
					if s.X >= v.X or s.Y >= v.Y then
						return false
					end
				elseif name == "AspectRatioRange" then
					local s = parent_size()
					local r = s.Y > 0 and s.X / s.Y or 0
					if r < v.Min or r >= v.Max then
						return false
					end
				elseif name == "PreferredInput" then
					if item_name(v) ~= input_kind() then
						return false
					end
				elseif name == "ViewportDisplaySize" then
					if item_name(v) ~= display_size() then
						return false
					end
				elseif name == "PreferredTextSize" then
					if item_name(v) ~= "Medium" then
						return false
					end
				elseif name == "ReducedMotionEnabled" then
					if v then
						return false
					end
				end
			end
			return true
		end

		local QUERY_CONDITIONS = {
			AspectRatioRange = true,
			MaxSize = true,
			MinSize = true,
			PreferredInput = true,
			PreferredTextSize = true,
			ReducedMotionEnabled = true,
			ViewportDisplaySize = true,
		}

		local function element(obj)
			local class = obj.ClassName
			local tags = {}
			for _, t in ipairs(obj:GetTags()) do
				tags[t] = true
			end
			return { obj = obj, class = class, name = obj.Name, tags = tags }
		end

		local function gui_state_name(e)
			local obj = e.obj
			if not isa(e.class, obj, "GuiObject") then
				return nil
			end
			local ok, on = pcall(function()
				return obj.Interactable
			end)
			if ok and on == false then
				return "NonInteractable"
			end
			return gui_states[obj] or "Idle"
		end

		local function has_query(e, name)
			local q = BUILT_IN_QUERIES[name]
			if q then
				return q()
			end
			for _, child in ipairs(e.obj:GetChildren()) do
				if child.Name == name and child.ClassName == "StyleQuery" then
					return query_active(child)
				end
			end
			return false
		end

		local function compound_matches(c, e)
			if c.class and not isa(e.class, e.obj, c.class) then
				return false
			end
			if c.name and e.name ~= c.name then
				return false
			end
			for _, t in ipairs(c.tags) do
				if not e.tags[t] then
					return false
				end
			end
			for _, s in ipairs(c.states) do
				if gui_state_name(e) ~= s then
					return false
				end
			end
			for _, q in ipairs(c.queries) do
				if not has_query(e, q) then
					return false
				end
			end
			return true
		end

		local function chain_matches(chain, n, path, depth)
			if depth < 1 or not compound_matches(chain[n].c, path[depth]) then
				return false
			end
			if n == 1 then
				return true
			end
			if chain[n].comb == ">" then
				return chain_matches(chain, n - 1, path, depth - 1)
			end
			for d = depth - 1, 1, -1 do
				if chain_matches(chain, n - 1, path, d) then
					return true
				end
			end
			return false
		end

		local function rule_list(base)
			local list = {}
			for i, child in ipairs(base:GetChildren()) do
				if child.ClassName == "StyleRule" then
					table.insert(list, { rule = child, at = rule_order[child] or (1e6 + i) })
				end
			end
			table.sort(list, function(a, b)
				return a.at < b.at
			end)
			for i, r in ipairs(list) do
				list[i] = r.rule
			end
			return list
		end

		local function derives_of(sheet)
			local list = {}
			for i, child in ipairs(sheet:GetChildren()) do
				if child.ClassName == "StyleDerive" then
					table.insert(list, { d = child, p = tonumber(child.Priority) or 0, i = i })
				end
			end
			table.sort(list, function(a, b)
				if a.p == b.p then
					return a.i < b.i
				end
				return a.p < b.p
			end)
			return list
		end

		local function collect_rules(base, parent_selector, chain, out, sheet)
			for _, rule in ipairs(rule_list(base)) do
				local text = nest(parent_selector, tostring(rule.Selector or ""))
				local ancestry = table.clone(chain)
				table.insert(ancestry, 1, rule)
				local chains = selector(text)
				if type(chains) == "table" then
					table.insert(out, {
						rule = rule,
						chains = chains,
						priority = tonumber(rule.Priority) or 0,
						order = #out,
						props = L.style_values(rule, STYLE_PROPS),
						moves = L.style_values(rule, STYLE_MOVES),
						ancestry = ancestry,
						sheet = sheet,
					})
				end
				collect_rules(rule, text, ancestry, out, sheet)
			end
		end

		local function sheet_chain(sheet, list, seen)
			if seen[sheet] then
				return
			end
			seen[sheet] = true
			local derives = derives_of(sheet)
			for _, d in ipairs(derives) do
				local other = d.d.StyleSheet
				if other then
					sheet_chain(other, list, seen)
				end
			end
			table.insert(list, sheet)
		end

		local function sheet_rules(sheet)
			local sheets = {}
			sheet_chain(sheet, sheets, {})
			local rules = {}
			for _, s in ipairs(sheets) do
				collect_rules(s, nil, {}, rules, s)
			end
			table.sort(rules, function(a, b)
				if a.priority == b.priority then
					return a.order < b.order
				end
				return a.priority < b.priority
			end)
			local token_sheets = {}
			for i = #sheets, 1, -1 do
				table.insert(token_sheets, sheets[i])
			end
			return rules, token_sheets
		end

		local function token(name, ancestry, sheets, depth)
			for _, holder in ipairs(ancestry) do
				local v = holder:GetAttribute(name)
				if v ~= nil then
					return v
				end
			end
			for _, s in ipairs(sheets) do
				local v = s:GetAttribute(name)
				if v ~= nil then
					return v
				end
			end
			return nil
		end

		local function resolve_token(v, ancestry, sheets)
			local depth = 0
			while type(v) == "string" and string.sub(v, 1, 1) == "$" and depth < 16 do
				v = token(string.sub(v, 2), ancestry, sheets)
				depth += 1
			end
			return v
		end

		local function tween_info(v, ancestry, sheets)
			v = resolve_token(v, ancestry, sheets)
			if typeof(v) == "TweenInfo" then
				return v
			end
			return nil
		end

		local function get(obj, prop)
			local ok, v = pcall(function()
				return obj[prop]
			end)
			if ok then
				return v
			end
			return nil
		end

		local function set(obj, prop, v)
			pcall(function()
				obj[prop] = v
			end)
		end

		local function fire_styled(obj, prop)
			local w = styled_watch[obj]
			if w then
				if w[prop] then
					w[prop]:Fire()
				end
				if w["*"] then
					w["*"]:Fire()
				end
			end
		end

		local function apply(obj, class, wanted, prev, now_styled)
			local now = {}
			for prop, e in pairs(wanted) do
				local v = resolve_token(e.value, e.rule.ancestry, e.sheets)
				if v ~= nil then
					local cur = get(obj, prop)
					local last = prev and prev[prop]
					local ours = (last ~= nil and (cur == last.value or last.moving)) or cur == default_of(class, prop)
					if ours then
						local base = last and last.base
						if base == nil then
							base = cur
						end
						local entry = { value = v, base = base }
						if last == nil or last.value ~= v or (cur ~= v and not last.moving) then
							local move = e.rule.moves[prop] or e.rule.moves["*"]
							local info = move and last ~= nil and tween_info(move, e.rule.ancestry, e.sheets)
							if info and cur ~= v then
								local ok = pcall(function()
									service("TweenService"):Create(obj, info, { [prop] = v }):Play()
								end)
								entry.moving = ok
								if not ok then
									set(obj, prop, v)
								end
							else
								set(obj, prop, v)
							end
							if last == nil or last.value ~= v then
								fire_styled(obj, prop)
							end
						elseif last.moving and cur ~= v then
							entry.moving = true
						end
						now[prop] = entry
					end
				end
			end
			if prev then
				for prop, last in pairs(prev) do
					if now[prop] == nil then
						if get(obj, prop) == last.value or last.moving then
							set(obj, prop, last.base)
						end
						fire_styled(obj, prop)
					end
				end
			end
			if next(now) then
				now_styled[obj] = now
			end
		end

		local function make_phantom(obj, key, p, made_now)
			local list = phantoms[obj]
			local made = list and list[key]
			if made and made.Parent ~= obj then
				made = nil
			end
			if not made then
				local ok, inst = pcall(Instance.new, p.class)
				if not ok then
					return nil
				end
				made = inst
				made.Name = p.name or p.class
				pcall(function()
					made.Archivable = false
				end)
				made.Parent = obj
			end
			made_now[obj] = made_now[obj] or {}
			made_now[obj][key] = made
			return made
		end

		local function style_tree(root, rules, sheets, now_styled, made_now, seen)
			local path = {}
			local function visit(obj, depth)
				if seen[obj] then
					return
				end
				seen[obj] = true
				local e = element(obj)
				path[depth] = e
				local wanted = {}
				local phantom_wanted = {}
				for _, r in ipairs(rules) do
					for _, chain in ipairs(r.chains) do
						if chain_matches(chain, #chain, path, depth) then
							local p = chain.phantom
							local target = wanted
							if p then
								local key = p.class .. "#" .. (p.name or "")
								local pw = phantom_wanted[key]
								if not pw then
									pw = { p = p, wanted = {} }
									phantom_wanted[key] = pw
								end
								target = pw.wanted
							end
							for prop, v in pairs(r.props) do
								target[prop] = { value = v, rule = r, sheets = sheets }
							end
						end
					end
				end
				for key, pw in pairs(phantom_wanted) do
					local made = make_phantom(obj, key, pw.p, made_now)
					if made then
						seen[made] = true
						if made.ClassName == "StyleQuery" then
							for prop, entry in pairs(pw.wanted) do
								if QUERY_CONDITIONS[prop] then
									local v = resolve_token(entry.value, entry.rule.ancestry, sheets)
									local was = L.style_values(made, QUERY)[prop]
									if was ~= v then
										L.style_set(made, QUERY, prop, v)
									end
								end
							end
						else
							apply(made, made.ClassName, pw.wanted, styled[made], now_styled)
						end
					end
				end
				apply(obj, e.class, wanted, styled[obj], now_styled)
				for _, child in ipairs(obj:GetChildren()) do
					if not string.match(child.ClassName, "^Style") then
						visit(child, depth + 1)
					end
				end
				path[depth] = nil
			end
			visit(root, 1)
		end

		function L.style_step()
			isa_cache = {}
			local now_styled, made_now, seen = {}, {}, {}
			for _, link in ipairs(L.style_links()) do
				local sheet = link.StyleSheet
				local root = link.Parent
				if sheet and root and sheet:IsDescendantOf(game) then
					local rules, sheets = sheet_rules(sheet)
					style_tree(root, rules, sheets, now_styled, made_now, seen)
				end
			end
			for obj, prev in pairs(styled) do
				if not now_styled[obj] then
					for prop, last in pairs(prev) do
						if obj.Parent ~= nil and (get(obj, prop) == last.value or last.moving) then
							set(obj, prop, last.base)
						end
						fire_styled(obj, prop)
					end
				end
			end
			for obj, list in pairs(phantoms) do
				for key, made in pairs(list) do
					if not (made_now[obj] and made_now[obj][key] == made) then
						made:Destroy()
					end
				end
			end
			styled = now_styled
			phantoms = made_now
			for obj, w in pairs(styled_watch) do
				if obj.Parent == nil and not styled[obj] then
					styled_watch[obj] = nil
				end
			end
			for obj in pairs(gui_states) do
				if obj.Parent == nil then
					gui_states[obj] = nil
				end
			end
		end

		function L.set_gui_state(obj, state)
			gui_states[obj] = state ~= "Idle" and state or nil
		end

		add(methods, "Instance", {
			GetStyled = function(self, prop)
				local s = styled[self]
				if s and s[prop] then
					return s[prop].value
				end
				return self[prop]
			end,
			GetStyledPropertyChangedSignal = function(self, prop)
				local w = styled_watch[self]
				if not w then
					w = {}
					styled_watch[self] = w
				end
				if not w[prop] then
					w[prop] = new_signal()
				end
				return w[prop]
			end,
			IsPropertyModified = function(self, prop)
				local cur = self[prop]
				local s = styled[self]
				if s and s[prop] and cur == s[prop].value then
					return false
				end
				return cur ~= default_of(self.ClassName, prop)
			end,
			ResetPropertyToDefault = function(self, prop)
				local _ = self[prop]
				self[prop] = default_of(self.ClassName, prop)
				local s = styled[self]
				if s and s[prop] then
					s[prop].value = self[prop]
				end
				L.style_touch()
			end,
			QueryDescendants = function(self, text)
				local chains = selector(tostring(text))
				if type(chains) ~= "table" then
					error("bad selector: " .. chains, 2)
				end
				local found, path = {}, { element(self) }
				local function visit(obj, depth)
					for _, child in ipairs(obj:GetChildren()) do
						path[depth] = element(child)
						for _, chain in ipairs(chains) do
							if not chain.phantom and chain_matches(chain, #chain, path, depth) then
								table.insert(found, child)
								break
							end
						end
						visit(child, depth + 1)
						path[depth] = nil
					end
				end
				visit(self, 2)
				return found
			end,
		})
		add(signals, "Instance", {
			StyledPropertiesChanged = function(self, sig)
				local w = styled_watch[self]
				if not w then
					w = {}
					styled_watch[self] = w
				end
				w["*"] = sig
			end,
		})

		add(getters, "GuiObject", {
			GuiState = function(self)
				local e = { obj = self, class = self.ClassName }
				return Enum.GuiState[gui_state_name(e)]
			end,
		})

		local function rules_changed(base)
			L.style_touch()
			local ok, sig = pcall(function()
				return base.StyleRulesChanged
			end)
			if ok and sig then
				sig:Fire()
			end
		end

		local function place_rules(base, list)
			for i, rule in ipairs(list) do
				rule_order[rule] = i
				if rule.Parent ~= base then
					rule.Parent = base
				end
			end
		end

		add(methods, "StyleBase", {
			GetStyleRules = function(self)
				return rule_list(self)
			end,
			InsertStyleRule = function(self, rule, priority)
				local list = rule_list(self)
				local at = table.find(list, rule)
				if at then
					table.remove(list, at)
				end
				priority = tonumber(priority)
				if priority == nil then
					table.insert(list, rule)
				else
					table.insert(list, math.clamp(math.floor(priority) + 1, 1, #list + 1), rule)
				end
				place_rules(self, list)
				rules_changed(self)
			end,
			SetStyleRules = function(self, rules)
				for _, old in ipairs(rule_list(self)) do
					if not table.find(rules, old) then
						old.Parent = nil
						rule_order[old] = nil
					end
				end
				place_rules(self, rules)
				rules_changed(self)
			end,
		})
		plain_signals("StyleBase", { "StyleRulesChanged" })

		local function set_all(self, prefix, values)
			for name in pairs(L.style_values(self, prefix)) do
				L.style_set(self, prefix, name, nil)
			end
			for name, v in pairs(values or {}) do
				if v ~= nil then
					L.style_set(self, prefix, name, v)
				end
			end
		end

		add(methods, "StyleRule", {
			SetProperty = function(self, name, value)
				L.style_set(self, STYLE_PROPS, name, value)
			end,
			SetProperties = function(self, values)
				set_all(self, STYLE_PROPS, values)
			end,
			GetProperty = function(self, name)
				return L.style_values(self, STYLE_PROPS)[name]
			end,
			GetProperties = function(self)
				return L.style_values(self, STYLE_PROPS)
			end,
			SetPropertyTransition = function(self, name, info)
				L.style_set(self, STYLE_MOVES, name, info)
			end,
			SetPropertyTransitions = function(self, values)
				local default = L.style_values(self, STYLE_MOVES)["*"]
				set_all(self, STYLE_MOVES, values)
				if default ~= nil and (values == nil or values["*"] == nil) then
					L.style_set(self, STYLE_MOVES, "*", default)
				end
			end,
			GetPropertyTransitions = function(self)
				local all = L.style_values(self, STYLE_MOVES)
				all["*"] = nil
				return all
			end,
			SetDefaultPropertyTransition = function(self, info)
				L.style_set(self, STYLE_MOVES, "*", info)
			end,
			GetDefaultPropertyTransition = function(self)
				return L.style_values(self, STYLE_MOVES)["*"]
			end,
		})
		add(getters, "StyleRule", {
			SelectorError = function(self)
				local got = selector(tostring(self.Selector or ""))
				if type(got) == "string" then
					return got
				end
				return ""
			end,
		})

		add(methods, "StyleSheet", {
			GetDerives = function(self)
				local out = {}
				for _, d in ipairs(derives_of(self)) do
					local sheet = d.d.StyleSheet
					if sheet then
						table.insert(out, sheet)
					end
				end
				return out
			end,
			SetDerives = function(self, sheets)
				for _, child in ipairs(self:GetChildren()) do
					if child.ClassName == "StyleDerive" then
						child:Destroy()
					end
				end
				for i, sheet in ipairs(sheets) do
					local d = Instance.new("StyleDerive")
					d.StyleSheet = sheet
					d.Priority = i - 1
					d.Parent = self
				end
				L.style_touch()
			end,
		})

		add(methods, "StyleQuery", {
			GetCondition = function(self, name)
				return L.style_values(self, QUERY)[name]
			end,
			GetConditions = function(self)
				return L.style_values(self, QUERY)
			end,
			SetCondition = function(self, name, value)
				if QUERY_CONDITIONS[name] then
					L.style_set(self, QUERY, name, value)
				end
			end,
			SetConditions = function(self, values)
				for name in pairs(L.style_values(self, QUERY)) do
					L.style_set(self, QUERY, name, nil)
				end
				for name, v in pairs(values or {}) do
					if QUERY_CONDITIONS[name] then
						L.style_set(self, QUERY, name, v)
					end
				end
			end,
		})
		add(getters, "StyleQuery", {
			IsActive = function(self)
				return query_active(self)
			end,
		})
	end)()

	-- Members' older spellings (mostly lower-case) that scripts written long
	-- ago still use, and the names they go by now. Only asked once nothing
	-- else answers, so a class's own member of that name always wins.
	local OLDER_NAMES = {
		-- Every instance
		children = "GetChildren",
		getChildren = "GetChildren",
		clone = "Clone",
		destroy = "Destroy",
		remove = "Remove",
		findFirstChild = "FindFirstChild",
		isA = "IsA",
		isDescendantOf = "IsDescendantOf",
		childAdded = "ChildAdded",
		changed = "Changed",
		-- The game and its services
		service = "GetService",
		getService = "GetService",
		getPlayers = "GetPlayers",
		players = "GetPlayers",
		playerFromCharacter = "GetPlayerFromCharacter",
		getMinutesAfterMidnight = "GetMinutesAfterMidnight",
		setMinutesAfterMidnight = "SetMinutesAfterMidnight",
		findPartOnRay = "FindPartOnRay",
		findPartsInRegion3 = "FindPartsInRegion3",
		-- Parts, models and characters
		breakJoints = "BreakJoints",
		makeJoints = "MakeJoints",
		resize = "Resize",
		getMass = "GetMass",
		takeDamage = "TakeDamage",
		loadAnimation = "LoadAnimation",
		lastForce = "GetLastForce",
		-- Sounds, tools and click detectors
		play = "Play",
		stop = "Stop",
		pause = "Pause",
		equipped = "Equipped",
		unequipped = "Unequipped",
		mouseClick = "MouseClick",
		keyDown = "KeyDown",
	}

	-- The methods made below for instances, by the instance's number.
	L.bound = {}

	-- Whether the layer has more for `key` in these groups than a value it
	-- starts as, and that value if it has one.
	function L.plain_start(groups, key)
		for _, group in ipairs(groups) do
			for _, kind in ipairs({ getters, setters, signals, methods }) do
				if kind[group] and kind[group][key] ~= nil then
					return true, nil
				end
			end
		end
		for _, group in ipairs(groups) do
			local p = props[group] and props[group][key]
			if p ~= nil then
				return p == NIL or enum_default[p] ~= nil, p
			end
		end
		return false, nil
	end

	-- (found, value) for member `key` of `obj`, whose groups are `groups`.
	function L.index(key_id, obj, key, groups)
		local s = slot(key_id)
		for _, group in ipairs(groups) do
			local get = getters[group] and getters[group][key]
			if get then
				return true, get(obj, s)
			end
		end
		local v = s.values[key]
		if v ~= nil then
			if v == NIL then
				return true, nil
			end
			return true, v
		end
		for _, group in ipairs(groups) do
			local p = props[group] and props[group][key]
			if p ~= nil then
				if p == NIL then
					return true, nil
				end
				if enum_default[p] then
					return true, resolve(p)
				end
				return true, p
			end
		end
		local sig = s.signals[key]
		if sig then
			return true, sig
		end
		for _, group in ipairs(groups) do
			local link = signals[group] and signals[group][key]
			if link then
				sig = new_signal()
				s.signals[key] = sig
				if type(link) == "function" then
					link(obj, sig, s)
				end
				return true, sig
			end
		end
		local bound = s.bound and s.bound[key]
		if bound then
			return true, bound
		end
		for _, group in ipairs(groups) do
			local m = methods[group] and methods[group][key]
			if m then
				bound = function(self, ...)
					CURRENT = s
					return m(self, ...)
				end
				s.bound = s.bound or {}
				s.bound[key] = bound
				-- (fast.rs looks here first the next time.)
				local id = tonumber(key_id)
				if id then
					local known = L.bound[id] or {}
					L.bound[id] = known
					known[key] = bound
				end
				return true, bound
			end
		end
		local plain = async_base(key)
		if plain then
			local ok, v = pcall(function()
				return obj[plain]
			end)
			if ok and type(v) == "function" then
				return true, v
			end
		end
		-- An older spelling of a member: answer with today's.
		local newer = OLDER_NAMES[key]
		if newer then
			local ok, v = pcall(function()
				return obj[newer]
			end)
			if ok and v ~= nil then
				return true, v
			end
		end
		return false
	end

	-- `allowed`: the class database knows `key`, so it may be stored even
	-- when the layer has nothing for it.
	function L.new_index(key_id, obj, key, value, groups, allowed)
		local s = slot(key_id)
		for _, group in ipairs(groups) do
			local set = setters[group] and setters[group][key]
			if set then
				set(obj, value, s)
				L.fire_changed(key_id, key)
				return true
			end
		end
		local known = s.values[key] ~= nil or allowed
		if not known then
			for _, group in ipairs(groups) do
				if (props[group] and props[group][key] ~= nil) or (getters[group] and getters[group][key]) then
					known = true
					break
				end
			end
		end
		if known then
			local before = s.values[key]
			s.values[key] = value == nil and NIL or value
			if before ~= s.values[key] then
				L.fire_changed(key_id, key)
			end
			return true
		end
		return false
	end

	-- Whether the layer handles setting `key` itself for these groups.
	function L.has_setter(groups, key)
		for _, group in ipairs(groups) do
			if setters[group] and setters[group][key] then
				return true
			end
		end
		return false
	end

	function L.signal()
		return new_signal()
	end

	-- Fires an object's event `key` with where the mouse is, if a script made it.
	function L.fire_mouse(key_id, key)
		local s = store[key_id]
		local sig = s and s.signals[key]
		if not sig then
			return
		end
		local player = game:GetService("Players").LocalPlayer
		local x, y = 0, 0
		if player then
			-- From the screen's corner, not from below the top bar.
			local at = service("UserInputService"):GetMouseLocation()
			x, y = at.X, at.Y
		end
		sig:Fire(x, y)
	end

	function L.fire_event(key_id, key, ...)
		local s = store[key_id]
		local sig = s and s.signals[key]
		if sig then
			sig:Fire(...)
		end
	end

	-- The event for changes to member `key` of an object, made when first asked.
	function L.changed_signal(key_id, key)
		local s = slot(key_id)
		s.changed = s.changed or {}
		local sig = s.changed[key]
		if not sig then
			sig = new_signal()
			s.changed[key] = sig
		end
		return sig
	end

	function L.fire_changed(key_id, key)
		L.input_actions_changed()
		local s = store[key_id]
		local sig = s and s.changed and s.changed[key]
		if sig then
			sig:Fire()
		end
		local any = s and s.signals.Changed
		if any then
			any:Fire(key)
		end
	end

	-- Members every instance has, for objects that only stand in for one
	-- (services and settings playlibre makes in Lua): (found, value).
	local COMMON = {
		GetPropertyChangedSignal = function(key_id, _, _, key)
			return L.changed_signal(key_id, key)
		end,
		GetAttribute = function(key_id, _, _, key)
			local a = slot(key_id).attributes
			return a and a[key]
		end,
		SetAttribute = function(key_id, _, _, key, value)
			local s = slot(key_id)
			s.attributes = s.attributes or {}
			s.attributes[key] = value
			L.fire_changed(key_id, "@" .. key)
			local sig = s.signals.AttributeChanged
			if sig then
				sig:Fire(key)
			end
		end,
		GetAttributes = function(key_id)
			return table.clone(slot(key_id).attributes or {})
		end,
		GetAttributeChangedSignal = function(key_id, _, _, key)
			return L.changed_signal(key_id, "@" .. key)
		end,
		IsA = function(_, name, _, other)
			return other == name or other == "Instance"
		end,
		GetFullName = function(_, name)
			return name
		end,
		FindFirstChild = function() end,
		FindFirstChildOfClass = function() end,
		FindFirstChildWhichIsA = function() end,
		FindFirstAncestor = function() end,
		FindFirstAncestorOfClass = function() end,
		FindFirstAncestorWhichIsA = function() end,
		FindFirstDescendant = function() end,
		WaitForChild = function() end,
		GetChildren = function()
			return {}
		end,
		GetDescendants = function()
			return {}
		end,
		IsDescendantOf = function(_, _, _, other)
			return other == game
		end,
		IsAncestorOf = function()
			return false
		end,
		Destroy = function() end,
		ClearAllChildren = function() end,
		GetTags = function()
			return {}
		end,
		HasTag = function()
			return false
		end,
		AddTag = function() end,
		RemoveTag = function() end,
	}
	local COMMON_SIGNALS =
		{ "Changed", "AttributeChanged", "ChildAdded", "ChildRemoved", "DescendantAdded", "DescendantRemoving", "AncestryChanged", "Destroying" }

	function L.common(key_id, name, key)
		local m = COMMON[key]
		if m then
			return true, function(_, ...)
				return m(key_id, name, nil, ...)
			end
		end
		if table.find(COMMON_SIGNALS, key) then
			local s = slot(key_id)
			local sig = s.signals[key]
			if not sig then
				sig = new_signal()
				s.signals[key] = sig
			end
			return true, sig
		end
		if key == "Parent" then
			return true, game
		elseif key == "Archivable" then
			return true, true
		elseif key == "ClassName" or key == "Name" then
			return true, name
		end
		return false
	end

	function L.forget(keys)
		for _, key_id in ipairs(keys) do
			L.forget_input_action(key_id)
			store[key_id] = nil
			local id = tonumber(key_id)
			if id then
				L.bound[id] = nil
			end
		end
	end

	------------------------------------------------------------------------------
	-- Globals
	------------------------------------------------------------------------------

	-- coroutine.finally: callbacks run once a coroutine ends, newest first.
	function L.coroutine_finally(co_lib, task_lib)
		local finals = setmetatable({}, { __mode = "k" })
		local watching = false
		local function run(co, ...)
			local list = finals[co]
			if not list then
				return
			end
			finals[co] = nil
			for i = #list, 1, -1 do
				list[i](...)
			end
		end
		local function settle(co, ok, ...)
			if finals[co] and co_lib.status(co) == "dead" then
				if ok then
					run(co, "finished", ...)
				else
					run(co, "error", (...))
				end
			end
			return ok, ...
		end
		local resume, close = co_lib.resume, co_lib.close
		co_lib.resume = function(co, ...)
			return settle(co, resume(co, ...))
		end
		co_lib.close = function(co)
			local dead = co_lib.status(co) == "dead"
			local ok, e = close(co)
			if finals[co] then
				run(co, dead and "finished" or "cancelled")
			end
			if not ok then
				return ok, e
			end
			return true
		end
		co_lib.wrap = function(f)
			local co = co_lib.create(f)
			return function(...)
				local function out(ok, ...)
					if not ok then
						error((...), 0)
					end
					return ...
				end
				return out(co_lib.resume(co, ...))
			end
		end
		if task_lib then
			local cancel, spawn = task_lib.cancel, task_lib.spawn
			task_lib.cancel = function(co)
				local alive = co_lib.status(co) ~= "dead"
				cancel(co)
				if alive then
					run(co, "cancelled")
				end
			end
			task_lib.spawn = function(f, ...)
				local co = spawn(f, ...)
				if finals[co] and co_lib.status(co) == "dead" then
					run(co, "finished")
				end
				return co
			end
		end
		co_lib.finally = function(co, callback)
			if type(co) ~= "thread" then
				error("invalid argument #1 to 'finally' (thread expected)", 2)
			end
			if type(callback) ~= "function" then
				error("invalid argument #2 to 'finally' (function expected)", 2)
			end
			local list = finals[co] or {}
			finals[co] = list
			table.insert(list, callback)
			if not watching then
				watching = true
				game:GetService("RunService").Heartbeat:Connect(function()
					for c in pairs(finals) do
						if co_lib.status(c) == "dead" then
							run(c, "finished")
						end
					end
				end)
			end
		end
	end


	function L.globals()
		State = Enum.HumanoidStateType
		-- (task.synchronize and task.desynchronize are in bindings.rs.)
		-- Profiler labels and memory categories: nothing to record them in.
		local dbg = g.debug
		dbg.profilebegin = function() end
		dbg.profileend = function() end
		local categories = setmetatable({}, { __mode = "k" })
		dbg.setmemorycategory = function(tag)
			local co = coroutine.running()
			local was = categories[co] or ""
			categories[co] = tostring(tag)
			return was
		end
		dbg.resetmemorycategory = function()
			categories[coroutine.running()] = nil
		end
		dbg.getmemorycategory = function()
			return categories[coroutine.running()] or ""
		end
		local buf = g.buffer
		buf.readvectorf32x2 = function(b, offset)
			return vector.create(buf.readf32(b, offset), buf.readf32(b, offset + 4), 0)
		end
		buf.readvectorf32x3 = function(b, offset)
			return vector.create(buf.readf32(b, offset), buf.readf32(b, offset + 4), buf.readf32(b, offset + 8))
		end
		buf.writevectorf32x2 = function(b, offset, v)
			buf.writef32(b, offset, v.X)
			buf.writef32(b, offset + 4, v.Y)
		end
		buf.writevectorf32x3 = function(b, offset, v)
			buf.writef32(b, offset, v.X)
			buf.writef32(b, offset + 4, v.Y)
			buf.writef32(b, offset + 8, v.Z)
		end
		L.coroutine_finally(g.coroutine, g.task)
		dbg.dumpcodesize = function() end
		local NORMALS = {
			Top = Vector3.new(0, 1, 0),
			Bottom = Vector3.new(0, -1, 0),
			Right = Vector3.new(1, 0, 0),
			Left = Vector3.new(-1, 0, 0),
			Back = Vector3.new(0, 0, 1),
			Front = Vector3.new(0, 0, -1),
		}
		g.Vector3.FromNormalId = function(id)
			return NORMALS[typeof(id) == "string" and id or id.Name] or Vector3.zero
		end
		g.Color3.toHSV = function(c)
			return c:ToHSV()
		end
		g.ElapsedTime = function()
			return elapsedTime()
		end
		g.PathWaypoint = table.freeze({
			new = function(position, action, label)
				return table.freeze(setmetatable({
					Position = position or Vector3.zero,
					Action = action or Enum.PathWaypointAction.Walk,
					Label = label or "",
				}, { __typeof = "PathWaypoint" }))
			end,
		})
		g.Vector3.FromAxis = function(axis)
			local n = typeof(axis) == "string" and axis or axis.Name
			return n == "X" and Vector3.xAxis or n == "Y" and Vector3.yAxis or Vector3.zAxis
		end
		-- The newer lower-case spellings of the two above.
		g.Vector3.fromNormalId = g.Vector3.FromNormalId
		g.Vector3.fromAxis = g.Vector3.FromAxis
		-- A new object like `existing`, with its properties but none of its children.
		g.Instance.fromExisting = function(existing)
			if typeof(existing) ~= "Instance" then
				error("Instance.fromExisting expects an Instance", 2)
			end
			local archivable = existing.Archivable
			existing.Archivable = true
			local copy = existing:Clone()
			existing.Archivable = archivable
			copy:ClearAllChildren()
			copy.Archivable = archivable
			return copy
		end
		local inside = setmetatable({}, { __mode = "k" })
		local function value_type(name, fields, members, writable)
			local obj
			obj = L.typed(name, function(k)
				local v = fields[k]
				if v ~= nil then
					return v
				end
				local m = members and members[k]
				if m ~= nil then
					return m
				end
				error(tostring(k) .. " is not a valid member of " .. name, 3)
			end, function(k, v)
				if not writable or fields[k] == nil then
					error(tostring(k) .. " cannot be assigned to", 3)
				end
				fields[k] = v
			end)
			inside[obj] = fields
			return obj
		end
		local handle_members = {
			Get = function(self)
				return inside[self].__target[1]
			end,
			Wait = function(self)
				return inside[self].__target[1]
			end,
		}
		g.InstanceHandle = table.freeze({
			new = function(instance)
				if instance ~= nil and typeof(instance) ~= "Instance" then
					error("InstanceHandle.new expects an Instance or nil", 2)
				end
				local target = setmetatable({ instance }, { __mode = "v" })
				return value_type("InstanceHandle", { __target = target }, handle_members)
			end,
		})
		local capabilities
		local function capability_names(...)
			local out = {}
			for i = 1, select("#", ...) do
				local v = select(i, ...)
				if typeof(v) == "SecurityCapabilities" then
					for n in pairs(inside[v].__set) do
						out[n] = true
					end
				elseif v ~= nil then
					local ok, item = pcall(function()
						return Enum.SecurityCapability[type(v) == "string" and v or v.Name]
					end)
					if not ok or item == nil then
						error("expected SecurityCapability items", 3)
					end
					out[item.Name] = true
				end
			end
			return out
		end
		local capability_members = {
			Add = function(self, ...)
				local set = table.clone(inside[self].__set)
				for n in pairs(capability_names(...)) do
					set[n] = true
				end
				return capabilities(set)
			end,
			Remove = function(self, ...)
				local set = table.clone(inside[self].__set)
				for n in pairs(capability_names(...)) do
					set[n] = nil
				end
				return capabilities(set)
			end,
			Contains = function(self, ...)
				local set = inside[self].__set
				for n in pairs(capability_names(...)) do
					if not set[n] then
						return false
					end
				end
				return true
			end,
		}
		capabilities = function(set)
			return value_type("SecurityCapabilities", { __set = set }, capability_members)
		end
		g.SecurityCapabilities = table.freeze({
			new = function(...)
				return capabilities(capability_names(...))
			end,
			fromCurrent = function()
				local set = {}
				for _, item in ipairs(Enum.SecurityCapability:GetEnumItems()) do
					set[item.Name] = true
				end
				return capabilities(set)
			end,
		})
		local user_members = {
			ToString = function(self)
				return string.format("%d-%d-%d", self.DomainType.Value, self.DomainId, self.Id)
			end,
		}
		local function user(kind, domain, id)
			return value_type("User", { Id = id, DomainType = kind, DomainId = domain }, user_members)
		end
		g.User = table.freeze({
			fromId = function(id)
				if type(id) ~= "number" or id ~= math.floor(id) then
					error("User.fromId expects a whole number", 2)
				end
				return user(Enum.DomainType.Experience, game.GameId, id)
			end,
			fromString = function(text)
				local kind, domain, id = tostring(text):match("^(%d+)%-(%d+)%-(%d+)$")
				local item = kind and Enum.DomainType:FromValue(tonumber(kind))
				if not item then
					error("User.fromString: not a User string", 2)
				end
				return user(item, tonumber(domain), tonumber(id))
			end,
		})
		g.CatalogSearchParams = table.freeze({
			new = function()
				return value_type("CatalogSearchParams", {
					SearchKeyword = "",
					MinPrice = 0,
					MaxPrice = 2147483647,
					SortType = Enum.CatalogSortType.Relevance,
					SortAggregation = Enum.CatalogSortAggregation.AllTime,
					CategoryFilter = Enum.CatalogCategoryFilter.None,
					SalesTypeFilter = Enum.SalesTypeFilter.All,
					BundleTypes = {},
					AssetTypes = {},
					IncludeOffSale = false,
					CreatorName = "",
					CreatorType = Enum.CreatorTypeFilter.All,
					CreatorId = 0,
					Limit = 30,
				}, nil, true)
			end,
		})
		-- Content: a picture by address, or one a script draws (an EditableImage).
		local ContentMeta = {
			__typeof = "Content",
			__eq = function(a, b)
				return a.SourceType == b.SourceType and a.Uri == b.Uri and a.Object == b.Object
			end,
		}
		local function content(kind, uri, object)
			return table.freeze(setmetatable({ SourceType = Enum.ContentSourceType[kind], Uri = uri, Object = object }, ContentMeta))
		end
		g.Content = table.freeze({
			none = content("None", nil, nil),
			fromUri = function(uri)
				return content("Uri", tostring(uri), nil)
			end,
			fromAssetId = function(id)
				return content("Uri", "rbxassetid://" .. tostring(id), nil)
			end,
			fromObject = function(obj)
				if obj == nil then
					error("Content.fromObject expects an EditableImage or EditableMesh", 2)
				end
				return content("Object", nil, obj)
			end,
		})
		-- (SharedTable is in shared_table.rs.)
		local shared_table = {}
		g.shared = shared_table
		g._G = shared_table
		g.Game = game
		g.Workspace = workspace
		local error_text = L.error_text
		local raw_pcall, raw_xpcall, raw_resume, raw_close = pcall, xpcall, coroutine.resume, coroutine.close
		local function caught(ok, ...)
			if ok or typeof((...)) ~= "error" then
				return ok, ...
			end
			local ok_text, text = raw_pcall(error_text, (...))
			return false, if ok_text then text else ..., select(2, ...)
		end
		g.pcall = function(...)
			return caught(raw_pcall(...))
		end
		g.xpcall = function(f, handler, ...)
			if type(handler) ~= "function" then
				return raw_xpcall(f, handler, ...)
			end
			return raw_xpcall(f, function(err)
				if typeof(err) == "error" then
					local ok_text, text = raw_pcall(error_text, err)
					if ok_text then
						err = text
					end
				end
				return handler(err)
			end, ...)
		end
		local co = g.coroutine
		co.resume = function(...)
			return caught(raw_resume(...))
		end
		co.close = function(...)
			return caught(raw_close(...))
		end
		g.ypcall = g.pcall
		g.Wait = g.wait
		g.Spawn = g.spawn
		g.Delay = g.delay
		g.version = function()
			return "0.1.0"
		end
		g.printidentity = function(prefix)
			print((prefix or "Current identity is") .. " 2")
		end

		local function box(min, max)
			return { CFrame = CFrame.new((min + max) / 2), Size = max - min, Min = min, Max = max }
		end
		local Region3Meta = { __typeof = "Region3" }
		Region3Meta.__index = Region3Meta
		Region3Meta.__eq = function(a, b)
			return a.CFrame == b.CFrame and a.Size == b.Size
		end
		Region3Meta.__tostring = function(r)
			return tostring(r.CFrame.Position) .. "; " .. tostring(r.Size)
		end
		function Region3Meta:ExpandToGrid(resolution)
			local half = self.Size / 2
			local lo, hi = self.CFrame.Position - half, self.CFrame.Position + half
			local function down(v)
				return math.floor(v / resolution) * resolution
			end
			local function up(v)
				return math.ceil(v / resolution) * resolution
			end
			return setmetatable(
				box(Vector3.new(down(lo.X), down(lo.Y), down(lo.Z)), Vector3.new(up(hi.X), up(hi.Y), up(hi.Z))),
				Region3Meta
			)
		end
		g.Region3 = table.freeze({
			new = function(min, max)
				min, max = min or Vector3.zero, max or Vector3.zero
				return setmetatable(box(min, max), Region3Meta)
			end,
		})
		g.Region3int16 = g.Region3
		local function int16(x, y, z)
			return Vector3.new(math.floor(x or 0), math.floor(y or 0), math.floor(z or 0))
		end
		g.Vector3int16 = table.freeze({ new = int16 })
		g.Vector2int16 = table.freeze({
			new = function(x, y)
				return Vector2.new(math.floor(x or 0), math.floor(y or 0))
			end,
		})

		local RectMeta = { __typeof = "Rect" }
		RectMeta.__eq = function(a, b)
			return a.Min == b.Min and a.Max == b.Max
		end
		RectMeta.__index = function(r, k)
			if k == "Width" then
				return r.Max.X - r.Min.X
			elseif k == "Height" then
				return r.Max.Y - r.Min.Y
			end
		end
		RectMeta.__tostring = function(r)
			return tostring(r.Min) .. ", " .. tostring(r.Max)
		end
		g.Rect = table.freeze({
			new = function(a, b, c, d)
				if typeof(a) == "Vector2" then
					return setmetatable({ Min = a, Max = b }, RectMeta)
				end
				return setmetatable({ Min = Vector2.new(a or 0, b or 0), Max = Vector2.new(c or 0, d or 0) }, RectMeta)
			end,
		})

		local function flags(kind, names)
			local meta = {
				__typeof = kind,
				__eq = function(a, b)
					for _, n in ipairs(names) do
						if a[n] ~= b[n] then
							return false
						end
					end
					return true
				end,
				__tostring = function(t)
					local on = {}
					for _, n in ipairs(names) do
						if t[n] then
							table.insert(on, n)
						end
					end
					return table.concat(on, ", ")
				end,
			}
			return function(...)
				local t = setmetatable({}, meta)
				for _, n in ipairs(names) do
					t[n] = false
				end
				for _, v in ipairs({ ... }) do
					local n = typeof(v) == "string" and v or v.Name
					t[n] = true
				end
				return setmetatable(t, meta)
			end
		end
		g.Faces = table.freeze({ new = flags("Faces", { "Top", "Bottom", "Left", "Right", "Back", "Front" }) })
		g.Axes = table.freeze({ new = flags("Axes", { "X", "Y", "Z", "Top", "Bottom", "Left", "Right", "Back", "Front" }) })

		local FontMeta = { __typeof = "Font" }
		FontMeta.__index = FontMeta
		FontMeta.__eq = function(a, b)
			return a.Family == b.Family and a.Weight == b.Weight and a.Style == b.Style
		end
		FontMeta.__tostring = function(f)
			return "Font { Family = " .. f.Family .. " }"
		end
		local ENUM_WEIGHTS = {
			{ "Semibold", "SemiBold" }, { "Bold", "Bold" }, { "Black", "Heavy" }, { "Medium", "Medium" },
			{ "Light", "Light" }, { "Italic", nil },
		}
		local function font(family, weight, style)
			local f = setmetatable({
				Family = family,
				Weight = weight or Enum.FontWeight.Regular,
				Style = style or Enum.FontStyle.Normal,
			}, FontMeta)
			f.Bold = f.Weight.Value >= 600
			return f
		end
		g.Font = table.freeze({
			new = font,
			fromEnum = function(e)
				local name = e and e.Name
				if type(name) ~= "string" then
					error("Font.fromEnum expects a Font", 2)
				end
				for _, w in ipairs(ENUM_WEIGHTS) do
					local base = string.match(name, "^(.-)" .. w[1] .. "$")
					if base and base ~= "" then
						local style = w[1] == "Italic" and Enum.FontStyle.Italic or nil
						local weight = w[2] and Enum.FontWeight[w[2]] or nil
						return font("playlibre://fonts/" .. base, weight, style)
					end
				end
				return font("playlibre://fonts/" .. name)
			end,
			fromName = function(name, weight, style)
				return font("playlibre://fonts/" .. name, weight, style)
			end,
			fromId = function(id, weight, style)
				return font("playlibre://fonts/" .. tostring(id), weight, style)
			end,
		})

		local function section(name, props)
			return stand_in(name, { props = props }, "settings:" .. name)
		end
		local settings_tree = {
			Rendering = section(
				"RenderSettings",
				{ QualityLevel = "QualityLevel.Automatic", MeshPartDetailLevel = "MeshPartDetailLevel.DistanceBased", EditQualityLevel = "QualityLevel.Automatic" }
			),
			Physics = section("PhysicsSettings", { AllowSleep = true, PhysicsEnvironmentalThrottle = NIL, AreOwnersShown = false }),
			Network = section("NetworkSettings", { IncomingReplicationLag = 0 }),
			Diagnostics = section("DebugSettings", {}),
		}
		g.settings = function()
			return settings_tree
		end
		local user_game_settings = stand_in("UserGameSettings", {
			props = {
				MasterVolume = 1,
				SavedQualityLevel = "SavedQualitySetting.Automatic",
				ComputerMovementMode = "ComputerMovementMode.UserChoice",
				ComputerCameraMovementMode = "ComputerCameraMovementMode.UserChoice",
				TouchMovementMode = "TouchMovementMode.UserChoice",
				MouseSensitivity = 1,
				RotationType = "RotationType.MovementRelative",
				GamepadCameraSensitivity = 1,
				Fullscreen = false,
				GraphicsQualityLevel = 0,
			},
			signals = { "FullscreenChanged", "StudioModeChanged" },
			methods = {
				GetCameraYInvertValue = function()
					return 1
				end,
				SetCameraYInvertVisible = function() end,
				InFullScreen = function()
					return false
				end,
				InStudioMode = function()
					return false
				end,
			},
		}, "settings:UserGameSettings")
		local user_settings = stand_in("UserSettings", {
			props = { GameSettings = user_game_settings },
			methods = {
				GetService = function(_, name)
					if name == "UserGameSettings" then
						return user_game_settings
					end
					error(tostring(name) .. " is not a valid service name", 0)
				end,
				IsUserFeatureEnabled = function()
					return false
				end,
			},
		}, "settings:UserSettings")
		g.UserSettings = function()
			return user_settings
		end
	end
end

do
	-- Touches ---------------------------------------------------------------
	-- The app passes every finger on the screen here; scripts hear of them as
	-- on the reference platform: TouchStarted, TouchMoved and TouchEnded with one InputObject
	-- per finger (the same one from start to end, as the reference platform gives), InputBegan,
	-- InputChanged and InputEnded with it too, and the gestures made of them:
	-- TouchTap, TouchTapInWorld, TouchLongPress, TouchPan, TouchPinch,
	-- TouchRotate and TouchSwipe.

	local UIS = "service:UserInputService"
	-- How far a finger may wander and still be tapping (pixels), how long a
	-- long press is, and how fast and far a swipe goes.
	local SLOP, LONG_PRESS, SWIPE_TIME, SWIPE_DISTANCE = 10, 0.5, 0.4, 50

	local fingers = {} -- id -> { obj, start, at, began, moved, gui }
	local order = {} -- ids, first finger first
	local gesture = { most = 0 } -- what the fingers on the screen are doing

	local function uis_event(name, ...)
		L.fire_event(UIS, name, ...)
	end

	local function positions()
		local out = {}
		for _, id in order do
			local f = fingers[id]
			table.insert(out, Vector2.new(f.at.X, f.at.Y))
		end
		return out
	end

	local function two()
		local a, b = fingers[order[1]], fingers[order[2]]
		if a and b and not order[3] then
			return a.at, b.at
		end
		return nil
	end

	-- Ends whichever gestures are going on, as the reference platform does when a finger lifts.
	local function end_two(processed)
		if gesture.pinch then
			uis_event("TouchPinch", positions(), gesture.scale or 1, 0, Enum.UserInputState.End, processed)
			gesture.pinch = nil
		end
		if gesture.rotate then
			uis_event("TouchRotate", positions(), gesture.rotation or 0, 0, Enum.UserInputState.End, processed)
			gesture.rotate = nil
		end
	end

	function L.touch_event(id, phase, x, y, processed, t)
		local at = Vector2.new(x, y)
		local f = fingers[id]
		if phase == "began" then
			local obj = {
				UserInputType = Enum.UserInputType.Touch,
				UserInputState = Enum.UserInputState.Begin,
				KeyCode = Enum.KeyCode.Unknown,
				Position = Vector3.new(x, y - GUI_INSET, 0),
				Delta = Vector3.zero,
			}
			function obj:IsA(class)
				return class == "InputObject" or class == "Instance"
			end
			function obj:IsModifierKeyDown()
				return false
			end
			end_two(processed)
			f = { obj = obj, start = at, at = at, began = t, last = t, moved = false, gui = processed }
			fingers[id] = f
			table.insert(order, id)
			gesture.most = math.max(gesture.most, #order)
			if #order == 2 then
				local a, b = two()
				gesture.width = (a - b).Magnitude
				gesture.angle = math.deg(math.atan2(b.Y - a.Y, b.X - a.X))
			end
			f.objects = L.gui_touch_input(x, y, obj)
			L.fire_input("began", obj, processed)
			uis_event("TouchStarted", obj, processed)
			return
		end
		if not f then
			return
		end
		local obj = f.obj
		if phase == "moved" then
			local dt = math.max(t - f.last, 1 / 240)
			local moved = at - f.at
			f.at, f.last = at, t
			obj.Delta = Vector3.new(moved.X, moved.Y, 0)
			obj.Position = Vector3.new(x, y - GUI_INSET, 0)
			obj.UserInputState = Enum.UserInputState.Change
			uis_event("InputChanged", obj, processed)
			uis_event("TouchMoved", obj, processed)
			if not f.moved and (at - f.start).Magnitude > SLOP then
				f.moved = true
				if f.pressed then
					uis_event("TouchLongPress", positions(), Enum.UserInputState.End, processed)
					f.pressed = nil
				end
			end
			if f.moved and id == order[1] then
				local state = gesture.pan and Enum.UserInputState.Change or Enum.UserInputState.Begin
				gesture.pan = true
				uis_event("TouchPan", positions(), at - f.start, moved / dt, state, processed)
			end
			local a, b = two()
			if a and gesture.width and gesture.width > 0 then
				local scale = (a - b).Magnitude / gesture.width
				local state = gesture.pinch and Enum.UserInputState.Change or Enum.UserInputState.Begin
				local speed = (scale - (gesture.scale or 1)) / dt
				gesture.pinch, gesture.scale = true, scale
				uis_event("TouchPinch", positions(), scale, speed, state, processed)
				local angle = math.deg(math.atan2(b.Y - a.Y, b.X - a.X))
				local rotation = (angle - gesture.angle + 180) % 360 - 180
				state = gesture.rotate and Enum.UserInputState.Change or Enum.UserInputState.Begin
				speed = (rotation - (gesture.rotation or 0)) / dt
				gesture.rotate, gesture.rotation = true, rotation
				uis_event("TouchRotate", positions(), rotation, speed, state, processed)
			end
			return
		end
		-- The finger lifted.
		obj.Position = Vector3.new(x, y - GUI_INSET, 0)
		obj.Delta = Vector3.zero
		obj.UserInputState = Enum.UserInputState.End
		f.at = at
		local held = t - f.began
		local travelled = at - f.start
		if f.pressed then
			uis_event("TouchLongPress", positions(), Enum.UserInputState.End, processed)
			L.gui_touch(x, y, "TouchLongPress", positions(), Enum.UserInputState.End)
		elseif not f.moved and #order == 1 then
			uis_event("TouchTap", { at }, processed)
			L.gui_touch(x, y, "TouchTap", { at })
			uis_event("TouchTapInWorld", at, processed)
		elseif f.moved and held <= SWIPE_TIME and travelled.Magnitude >= SWIPE_DISTANCE then
			local direction
			if math.abs(travelled.X) > math.abs(travelled.Y) then
				direction = travelled.X > 0 and Enum.SwipeDirection.Right or Enum.SwipeDirection.Left
			else
				direction = travelled.Y > 0 and Enum.SwipeDirection.Down or Enum.SwipeDirection.Up
			end
			uis_event("TouchSwipe", direction, gesture.most, processed)
		end
		end_two(processed)
		if id == order[1] and gesture.pan then
			uis_event("TouchPan", positions(), travelled, Vector2.zero, Enum.UserInputState.End, processed)
			gesture.pan = nil
		end
		L.gui_touch_input(x, y, obj, f.objects)
		L.fire_input("ended", obj, processed)
		uis_event("TouchEnded", obj, processed)
		fingers[id] = nil
		table.remove(order, table.find(order, id))
		if #order == 0 then
			gesture = { most = 0 }
		elseif #order == 2 then
			local a, b = two()
			gesture.width = (a - b).Magnitude
			gesture.angle = math.deg(math.atan2(b.Y - a.Y, b.X - a.X))
		end
	end

	-- A finger held still for a while is a long press.
	function L.touch_tick(t)
		if #order ~= 1 then
			return
		end
		local f = fingers[order[1]]
		if not f.moved and not f.pressed and t - f.began >= LONG_PRESS then
			f.pressed = true
			uis_event("TouchLongPress", positions(), Enum.UserInputState.Begin, f.gui)
			L.gui_touch(f.at.X, f.at.Y, "TouchLongPress", positions(), Enum.UserInputState.Begin)
		end
	end

	-- Whether the game wants the stick and jump button on screen: not when a
	-- script set UserInputService.ModalEnabled, turned GuiService's
	-- TouchControlsEnabled off, or moves the character itself
	-- (DevTouchMovementMode Scriptable, which is `scripted`).
	function L.touch_controls_shown(scripted)
		if scripted then
			return false
		end
		local uis = store[UIS]
		if uis and uis.values.ModalEnabled == true then
			return false
		end
		local gui = store["service:GuiService"]
		if gui and gui.values.TouchControlsEnabled == false then
			return false
		end
		if player_modules and not player_modules.PlayerModule.GetControls().enabled then
			return false
		end
		return true
	end

	-- (Asked every frame: the name is only worked out for another value.)
	local behavior, behavior_name = nil, "Default"
	function L.mouse_behavior()
		local uis = store[UIS]
		local v = uis and uis.values.MouseBehavior
		if v ~= behavior then
			behavior = v
			behavior_name = v ~= nil and string.match(tostring(v), "([^%.]+)$") or "Default"
		end
		return behavior_name, not (uis and uis.values.MouseIconEnabled == false)
	end
end

-- The player's own controls, as the reference platform's PlayerModule hands
-- them to local scripts: the ControlModule turns them off and on and says
-- where they point. The CameraModule is there for scripts that look for it.
function L.player_module(kind)
	if not player_modules then
		local controls = { enabled = true }
		function controls:Enable(on)
			controls.enabled = on ~= false
			L.set_controls(controls.enabled)
		end
		function controls:Disable()
			controls:Enable(false)
		end
		function controls:GetMoveVector()
			local d = L.move_input()
			local ahead, right = L.camera_ways()
			return Vector3.new(d:Dot(right), 0, -d:Dot(ahead))
		end
		function controls:GetActiveController()
			return {
				enabled = controls.enabled,
				GetMoveVector = function()
					return controls:GetMoveVector()
				end,
			}
		end
		local cameras = {}
		player_modules = {
			PlayerModule = {
				GetControls = function()
					return controls
				end,
				GetCameras = function()
					return cameras
				end,
			},
			ControlModule = controls,
			CameraModule = cameras,
		}
	end
	return player_modules[kind]
end

------------------------------------------------------------------------------
-- Moving round the GUI with a controller
--
-- GuiService.SelectedObject is the GUI object a controller (or the arrow
-- keys, after `\`) has selected. The engine asks for it each frame to draw
-- it highlighted, and calls `gui_navigate` for the d-pad, the left stick,
-- the back button and B. Moving goes to the object the selected one's
-- NextSelectionUp (Down, Left, Right) names when it can be selected, or
-- else to the nearest selectable object that way on screen.
------------------------------------------------------------------------------

local GUI_SERVICE = "service:GuiService"

-- Whether `obj` shows: it and everything it's in are visible, up to an
-- enabled ScreenGui in the local player's GUI.
local function gui_shown(obj)
	local o = obj
	while o do
		if o:IsA("ScreenGui") then
			local holder = o.Parent
			return o.Enabled and holder ~= nil and holder:IsA("PlayerGui")
		elseif o:IsA("GuiObject") then
			if not o.Visible then
				return false
			end
		else
			return false
		end
		o = o.Parent
	end
	return false
end

local function gui_selectable(obj)
	if typeof(obj) ~= "Instance" or not obj:IsA("GuiObject") then
		return false
	end
	local ok, yes = pcall(function()
		local size = obj.AbsoluteSize
		return obj.Selectable and obj.Interactable ~= false and size.X > 0 and size.Y > 0
	end)
	return ok and yes and gui_shown(obj)
end

-- Every selectable object inside `root` (the player's whole GUI when nil).
local function gui_choices(root)
	if root == nil then
		local player = game:GetService("Players").LocalPlayer
		root = player and player:FindFirstChildOfClass("PlayerGui")
	end
	local list = {}
	if typeof(root) ~= "Instance" then
		return list
	end
	for _, d in ipairs(root:GetDescendants()) do
		if gui_selectable(d) then
			table.insert(list, d)
		end
	end
	return list
end

-- The one to start on: lowest SelectionOrder, then highest, then leftmost.
local function gui_first(list)
	local best
	local function key(o)
		local at = o.AbsolutePosition
		return o.SelectionOrder or 0, at.Y, at.X
	end
	for _, o in ipairs(list) do
		if best == nil then
			best = o
		else
			local a1, a2, a3 = key(o)
			local b1, b2, b3 = key(best)
			if a1 < b1 or (a1 == b1 and (a2 < b2 or (a2 == b2 and a3 < b3))) then
				best = o
			end
		end
	end
	return best
end

local function gui_set_selected(obj)
	L.service_extra_set("GuiService", "SelectedObject", obj)
end

function L.gui_selection_moved(before, now)
	if typeof(before) == "Instance" and before ~= now then
		pcall(function()
			before.SelectionLost:Fire()
		end)
	end
	if typeof(now) == "Instance" and before ~= now then
		pcall(function()
			now.SelectionGained:Fire()
		end)
	end
end

-- GuiService:Select(parent): the first selectable object inside `parent`.
function L.gui_select_in(parent)
	local found = gui_first(gui_choices(parent))
	if found then
		gui_set_selected(found)
	end
end

function L.gui_selected()
	local s = store[GUI_SERVICE]
	local v = s and s.values.SelectedObject
	if typeof(v) ~= "Instance" or not gui_shown(v) then
		return nil
	end
	return v
end

local GUI_WAYS = {
	Up = function(d)
		return -d.Y, d.X
	end,
	Down = function(d)
		return d.Y, d.X
	end,
	Left = function(d)
		return -d.X, d.Y
	end,
	Right = function(d)
		return d.X, d.Y
	end,
}

function L.gui_navigate(how)
	local s = slot(GUI_SERVICE)
	local enabled = s.values.GuiNavigationEnabled
	local auto = s.values.AutoSelectGuiEnabled
	local current = L.gui_selected()
	if how == "Clear" then
		gui_set_selected(nil)
		return
	end
	if how == "Toggle" then
		if current then
			gui_set_selected(nil)
		elseif enabled ~= false and auto ~= false then
			L.gui_select_in(nil)
		end
		return
	end
	local way = GUI_WAYS[how]
	if not way or not current or enabled == false then
		return
	end
	local named = current["NextSelection" .. how]
	if gui_selectable(named) then
		gui_set_selected(named)
		return
	end
	local function middle(o)
		return o.AbsolutePosition + o.AbsoluteSize / 2
	end
	local from = middle(current)
	local best, best_score
	for _, o in ipairs(gui_choices(nil)) do
		if o ~= current then
			local ahead, aside = way(middle(o) - from)
			if ahead > 1 then
				local score = ahead + 2 * math.abs(aside)
				if best_score == nil or score < best_score then
					best, best_score = o, score
				end
			end
		end
	end
	if best then
		gui_set_selected(best)
	end
end

------------------------------------------------------------------------------
-- The mouse pointer's picture
--
-- UserInputService.MouseIcon wins, then the local player's Mouse.Icon, then
-- the CursorIcon of the click detector (or drag detector) the mouse is
-- over. The host app draws it in place of the system pointer.
------------------------------------------------------------------------------

local function icon_text(v)
	if typeof(v) == "Content" then
		v = v.Uri
	end
	if type(v) == "string" and v ~= "" then
		return v
	end
	return nil
end

-- Asking the mouse what it points at casts a ray, so it's only done when
-- some click detector has a cursor (`detectors`, from the engine).
-- What the mouse looks through: its TargetFilter, and all in it.
function L.mouse_filter()
	local m = store["service:Mouse"]
	return m and m.values.TargetFilter
end

function L.mouse_icon(detectors)
	local uis = store["service:UserInputService"]
	if uis then
		if uis.values.MouseIconEnabled == false then
			return ""
		end
		local own = icon_text(uis.values.MouseIcon)
		if own then
			return own
		end
	end
	local ok, m = pcall(mouse)
	if not ok or m == nil then
		return ""
	end
	local got, icon = pcall(function()
		return icon_text(m.Icon)
	end)
	if got and icon then
		return icon
	end
	if not detectors then
		return ""
	end
	local found = ""
	pcall(function()
		local at = m.Target
		while at and at ~= workspace do
			local detector = at:FindFirstChildWhichIsA("ClickDetector")
			if detector then
				found = icon_text(detector.CursorIcon) or ""
				return
			end
			at = at.Parent
			if at and not at:IsA("Model") then
				return
			end
		end
	end)
	return found
end

L.parts = {
	add = add,
	props = props,
	getters = getters,
	setters = setters,
	methods = methods,
	signals = signals,
	plain_signals = plain_signals,
	signals = signals,
	new_signal = new_signal,
	slot = slot,
	NIL = NIL,
	SERVICES = SERVICES,
	SERVICE_EXTRAS = SERVICE_EXTRAS,
	empty_pages = empty_pages,
	current = function()
		return CURRENT
	end,
}

return L
