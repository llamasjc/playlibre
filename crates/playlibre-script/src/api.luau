local L, g = ...
local P = L.parts
local add, methods, getters, setters, props = P.add, P.methods, P.getters, P.setters, P.props
local plain_signals, new_signal, NIL = P.plain_signals, P.new_signal, P.NIL
local SERVICES, SERVICE_EXTRAS = P.SERVICES, P.SERVICE_EXTRAS
local current = P.current

local function service_methods(name, list)
	add(methods, name, list)
	for _, defs in ipairs({ SERVICES, SERVICE_EXTRAS }) do
		local def = defs[name]
		if def == nil and defs == SERVICE_EXTRAS then
			def = {}
			defs[name] = def
		end
		if def then
			def.methods = def.methods or {}
			for k, v in pairs(list) do
				if def.methods[k] == nil then
					def.methods[k] = v
				end
			end
		end
	end
end

local function service_signals(name, list)
	plain_signals(name, list)
	for _, defs in ipairs({ SERVICES, SERVICE_EXTRAS }) do
		local def = defs[name]
		if def == nil and defs == SERVICE_EXTRAS then
			def = {}
			defs[name] = def
		end
		if def then
			def.signals = def.signals or {}
			for _, n in ipairs(list) do
				if not table.find(def.signals, n) then
					table.insert(def.signals, n)
				end
			end
		end
	end
end

local function service_props(name, list)
	for _, defs in ipairs({ SERVICES, SERVICE_EXTRAS }) do
		local def = defs[name]
		if def then
			def.props = def.props or {}
			for k, v in pairs(list) do
				if def.props[k] == nil then
					def.props[k] = v
				end
			end
		end
	end
	add(props, name, list)
end

local per = setmetatable({}, { __mode = "k" })
local function own(s, key, make)
	local t = per[s]
	if not t then
		t = {}
		per[s] = t
	end
	local v = t[key]
	if v == nil then
		v = make()
		t[key] = v
	end
	return v
end

local function children_of(obj, class)
	local out = {}
	for _, c in ipairs(obj:GetChildren()) do
		if c:IsA(class) then
			table.insert(out, c)
		end
	end
	return out
end

------------------------------------------------------------------------------
-- Curve keys and control points
------------------------------------------------------------------------------

local function interp(v)
	if v == nil then
		return Enum.KeyInterpolationMode.Cubic
	end
	if type(v) == "string" then
		return Enum.KeyInterpolationMode[v]
	end
	return v
end

local function key_type(name, check)
	local meta = {}
	meta.__index = function(_, k)
		error(tostring(k) .. " is not a valid member of " .. name, 2)
	end
	meta.__newindex = function(t, k, v)
		if k == "LeftTangent" or k == "RightTangent" then
			rawset(t, k, v)
		else
			error(tostring(k) .. " cannot be assigned to", 2)
		end
	end
	meta.__tostring = function(k)
		return string.format("%s(%s, %s)", name, tostring(rawget(k, "Time")), tostring(rawget(k, "Value")))
	end
	meta.__eq = function(a, b)
		return rawget(a, "Time") == rawget(b, "Time")
			and rawget(a, "Value") == rawget(b, "Value")
			and rawget(a, "Interpolation") == rawget(b, "Interpolation")
	end
	meta.__typeof = name
	local function new(time, value, mode)
		if type(time) ~= "number" then
			error(name .. ".new expects a time", 2)
		end
		check(value)
		return setmetatable({
			Time = time,
			Value = value,
			Interpolation = interp(mode),
			LeftTangent = 0,
			RightTangent = 0,
		}, meta)
	end
	return table.freeze({ new = new }), meta
end

local FloatCurveKey, FloatKeyMeta = key_type("FloatCurveKey", function(v)
	if type(v) ~= "number" then
		error("FloatCurveKey.new expects a number value", 3)
	end
end)
local RotationCurveKey, RotationKeyMeta = key_type("RotationCurveKey", function(v)
	if typeof(v) ~= "CFrame" then
		error("RotationCurveKey.new expects a CFrame", 3)
	end
end)
local ValueCurveKey, ValueKeyMeta = key_type("ValueCurveKey", function() end)
g.FloatCurveKey = FloatCurveKey
g.RotationCurveKey = RotationCurveKey
g.ValueCurveKey = ValueCurveKey

local function is_key(k, meta)
	return type(k) == "table" and getmetatable(k) == meta
end

local PointMeta = {}
PointMeta.__index = function(_, k)
	error(tostring(k) .. " is not a valid member of Path2DControlPoint", 2)
end
PointMeta.__newindex = function()
	error("Path2DControlPoint can't be changed", 2)
end
PointMeta.__eq = function(a, b)
	return rawget(a, "Position") == rawget(b, "Position")
		and rawget(a, "LeftTangent") == rawget(b, "LeftTangent")
		and rawget(a, "RightTangent") == rawget(b, "RightTangent")
end
PointMeta.__tostring = function(p)
	return "Path2DControlPoint(" .. tostring(rawget(p, "Position")) .. ")"
end
PointMeta.__typeof = "Path2DControlPoint"
local function control_point(position, left, right)
	local zero = UDim2.new()
	return setmetatable({
		Position = position or zero,
		LeftTangent = left or zero,
		RightTangent = right or zero,
	}, PointMeta)
end
g.Path2DControlPoint = table.freeze({ new = control_point })

------------------------------------------------------------------------------
-- Curves
------------------------------------------------------------------------------

local function copy_key(k)
	local c = setmetatable(table.clone(k), getmetatable(k))
	return c
end

local function sorted_insert(list, key)
	for i, k in ipairs(list) do
		if k.Time == key.Time then
			list[i] = key
			return i
		elseif k.Time > key.Time then
			table.insert(list, i, key)
			return i
		end
	end
	table.insert(list, key)
	return #list
end

local function hermite(a, b, t, span)
	local t2, t3 = t * t, t * t * t
	local h00 = 2 * t3 - 3 * t2 + 1
	local h10 = t3 - 2 * t2 + t
	local h01 = -2 * t3 + 3 * t2
	local h11 = t3 - t2
	return h00 * a.Value + h10 * span * a.RightTangent + h01 * b.Value + h11 * span * b.LeftTangent
end

local function mix(a, b, t)
	if type(a) == "number" and type(b) == "number" then
		return a + (b - a) * t
	end
	local ok, v = pcall(function()
		return a:Lerp(b, t)
	end)
	if ok then
		return v
	end
	return a
end

local function sample(list, time, lerp)
	local n = #list
	if n == 0 then
		return nil
	end
	if time <= list[1].Time then
		return list[1].Value
	end
	if time >= list[n].Time then
		return list[n].Value
	end
	for i = 1, n - 1 do
		local a, b = list[i], list[i + 1]
		if time >= a.Time and time < b.Time then
			local span = b.Time - a.Time
			local t = span > 0 and (time - a.Time) / span or 0
			local mode = a.Interpolation
			if mode == Enum.KeyInterpolationMode.Constant then
				return a.Value
			elseif mode == Enum.KeyInterpolationMode.Cubic and type(a.Value) == "number" then
				return hermite(a, b, t, span)
			elseif mode == Enum.KeyInterpolationMode.Cubic then
				local s = t * t * (3 - 2 * t)
				return lerp(a.Value, b.Value, s)
			end
			return lerp(a.Value, b.Value, t)
		end
	end
	return list[n].Value
end

local function indices_at(list, time)
	local n = #list
	if n == 0 then
		return {}
	end
	if time < list[1].Time then
		return { 0, 1 }
	end
	for i = 1, n do
		if list[i].Time == time then
			return { i, i }
		end
		if list[i + 1] and time < list[i + 1].Time then
			return { i, i + 1 }
		end
	end
	return { n, n + 1 }
end

local function curve(class, meta, lerp, value_type)
	local function keys(s)
		return own(s, "keys", function()
			return {}
		end)
	end
	local function changed(self)
		pcall(function()
			L.fire_changed(current().key_id, "Length")
		end)
	end
	add(getters, class, {
		Length = function(_, s)
			return #keys(s)
		end,
	})
	local m = {
		GetKeys = function()
			local out = {}
			for i, k in ipairs(keys(current())) do
				out[i] = copy_key(k)
			end
			return out
		end,
		GetKeyAtIndex = function(_, index)
			local k = keys(current())[index]
			return k and copy_key(k)
		end,
		GetKeyIndicesAtTime = function(_, time)
			return indices_at(keys(current()), time)
		end,
		GetValueAtTime = function(_, time)
			return sample(keys(current()), time, lerp)
		end,
		InsertKey = function(self, key)
			if not is_key(key, meta) then
				error(class .. ":InsertKey expects a " .. meta.__typeof, 2)
			end
			local list = keys(current())
			local i = sorted_insert(list, copy_key(key))
			changed(self)
			return { i, #list }
		end,
		RemoveKeyAtIndex = function(self, start, count)
			local list = keys(current())
			count = count or 1
			local removed = 0
			for _ = 1, count do
				if list[start] == nil then
					break
				end
				table.remove(list, start)
				removed += 1
			end
			changed(self)
			return removed
		end,
		SetKeys = function(self, new)
			local s = current()
			local list = {}
			for _, k in ipairs(new or {}) do
				if not is_key(k, meta) then
					error(class .. ":SetKeys expects " .. meta.__typeof .. "s", 2)
				end
				sorted_insert(list, copy_key(k))
			end
			own(s, "keys", function()
				return {}
			end)
			per[s].keys = list
			changed(self)
			return #list
		end,
	}
	if value_type then
		add(getters, class, {
			ValueType = function(_, s)
				local k = keys(s)[1]
				return k and typeof(k.Value) or ""
			end,
		})
		m.InsertKeyValue = function(self, time, value, mode)
			local list = keys(current())
			local i = sorted_insert(list, ValueCurveKey.new(time, value, mode))
			changed(self)
			return { i, #list }
		end
	end
	add(methods, class, m)
end

curve("FloatCurve", FloatKeyMeta, mix)
curve("RotationCurve", RotationKeyMeta, function(a, b, t)
	return a:Lerp(b, t)
end)
curve("ValueCurve", ValueKeyMeta, mix, true)

local function marker_list(s)
	return own(s, "markers", function()
		return {}
	end)
end
add(getters, "MarkerCurve", {
	Length = function(_, s)
		return #marker_list(s)
	end,
})
add(methods, "MarkerCurve", {
	GetMarkers = function()
		local out = {}
		for i, m in ipairs(marker_list(current())) do
			out[i] = { Time = m.Time, Value = m.Value }
		end
		return out
	end,
	GetMarkerAtIndex = function(_, i)
		local m = marker_list(current())[i]
		return m and { Time = m.Time, Value = m.Value }
	end,
	InsertMarkerAtTime = function(_, time, value)
		local list = marker_list(current())
		local i = #list + 1
		for j, m in ipairs(list) do
			if m.Time > time then
				i = j
				break
			end
		end
		table.insert(list, i, { Time = time, Value = tostring(value) })
		return { i, #list }
	end,
	RemoveMarkerAtIndex = function(_, start, count)
		local list = marker_list(current())
		local removed = 0
		for _ = 1, count or 1 do
			if list[start] == nil then
				break
			end
			table.remove(list, start)
			removed += 1
		end
		return removed
	end,
})

local function channel(self, name)
	for _, c in ipairs(self:GetChildren()) do
		if c.Name == name and c:IsA("FloatCurve") then
			return c
		end
	end
	return nil
end
local function channels(self, time)
	local out = {}
	for i, n in ipairs({ "X", "Y", "Z" }) do
		local c = channel(self, n)
		out[i] = c and c:GetValueAtTime(time)
	end
	return out
end
local xyz = {
	X = function(self)
		return channel(self, "X")
	end,
	Y = function(self)
		return channel(self, "Y")
	end,
	Z = function(self)
		return channel(self, "Z")
	end,
}
add(methods, "Vector3Curve", table.clone(xyz))
add(methods, "Vector3Curve", { GetValueAtTime = channels })
add(methods, "EulerRotationCurve", table.clone(xyz))
add(methods, "EulerRotationCurve", {
	GetAnglesAtTime = channels,
	GetRotationAtTime = function(self, time)
		local a = channels(self, time)
		local x, y, z = a[1] or 0, a[2] or 0, a[3] or 0
		local order = self.RotationOrder
		local name = typeof(order) == "EnumItem" and order.Name or "XYZ"
		local parts = { X = CFrame.Angles(x, 0, 0), Y = CFrame.Angles(0, y, 0), Z = CFrame.Angles(0, 0, z) }
		local cf = CFrame.new()
		for i = 1, 3 do
			cf = cf * parts[string.sub(name, i, i)]
		end
		return cf
	end,
})

local COMPONENTS = {
	ColorRGB = { "R", "G", "B" },
	ColorHSV = { "H", "S", "V" },
	NumberRange = { "Min", "Max" },
	Rect = { "MinX", "MinY", "MaxX", "MaxY" },
	UDim = { "Scale", "Offset" },
	UDim2 = { "XScale", "XOffset", "YScale", "YOffset" },
	Vector2 = { "X", "Y" },
	Vector3 = { "X", "Y", "Z" },
}
local BUILD = {
	ColorRGB = Color3.new,
	ColorHSV = Color3.fromHSV,
	NumberRange = function(a, b)
		return NumberRange.new(math.min(a, b), math.max(a, b))
	end,
	Rect = function(...)
		return Rect.new(...)
	end,
	UDim = UDim.new,
	UDim2 = UDim2.new,
	Vector2 = Vector2.new,
	Vector3 = Vector3.new,
}
local function curve_type(self)
	local t = self.CurveType
	return typeof(t) == "EnumItem" and t.Name or "Vector3"
end
add(methods, "CompositeValueCurve", {
	GetComponentCurves = function(self)
		local out = {}
		for i, n in ipairs(COMPONENTS[curve_type(self)] or {}) do
			local c = channel(self, n)
			if not c then
				c = Instance.new("FloatCurve")
				c.Name = n
				c.Parent = self
			end
			out[i] = c
		end
		return out
	end,
	GetValueAtTime = function(self, time)
		local kind = curve_type(self)
		local values = {}
		for i, n in ipairs(COMPONENTS[kind] or {}) do
			local c = channel(self, n)
			values[i] = c and c:GetValueAtTime(time) or 0
		end
		return BUILD[kind](table.unpack(values))
	end,
})

------------------------------------------------------------------------------
-- Keyframe sequences
------------------------------------------------------------------------------

local function adder(class, what)
	return function(self, item)
		if typeof(item) ~= "Instance" or not item:IsA(class) then
			error(what .. " expects a " .. class, 2)
		end
		item.Parent = self
	end
end
local function remover(class, what)
	return function(self, item)
		if typeof(item) ~= "Instance" or not item:IsA(class) then
			error(what .. " expects a " .. class, 2)
		end
		if item.Parent == self then
			item.Parent = nil
		end
	end
end
local function getter(class)
	return function(self)
		return children_of(self, class)
	end
end
add(methods, "KeyframeSequence", {
	AddKeyframe = adder("Keyframe", "AddKeyframe"),
	RemoveKeyframe = remover("Keyframe", "RemoveKeyframe"),
	GetKeyframes = getter("Keyframe"),
})
add(methods, "Keyframe", {
	AddPose = adder("Pose", "AddPose"),
	RemovePose = remover("Pose", "RemovePose"),
	GetPoses = getter("Pose"),
	AddMarker = adder("KeyframeMarker", "AddMarker"),
	RemoveMarker = remover("KeyframeMarker", "RemoveMarker"),
	GetMarkers = getter("KeyframeMarker"),
})
add(methods, "Pose", {
	AddSubPose = adder("Pose", "AddSubPose"),
	RemoveSubPose = remover("Pose", "RemoveSubPose"),
	GetSubPoses = getter("Pose"),
})

------------------------------------------------------------------------------
-- Path2D
------------------------------------------------------------------------------

local function points_of(s)
	return own(s, "points", function()
		return {}
	end)
end
local function container_size(self)
	local p = self.Parent
	local ok, size = pcall(function()
		return p.AbsoluteSize
	end)
	if ok and typeof(size) == "Vector2" then
		return size
	end
	return Vector2.zero
end
local function px(u, size)
	return Vector2.new(u.X.Scale * size.X + u.X.Offset, u.Y.Scale * size.Y + u.Y.Offset)
end
local function segments(self, s)
	local pts = points_of(s)
	local size = container_size(self)
	local out = {}
	local n = #pts
	local closed = n > 1 and self.Closed
	local last = closed and n or n - 1
	for i = 1, last do
		local a, b = pts[i], pts[i % n + 1]
		local p0 = px(a.Position, size)
		local p3 = px(b.Position, size)
		table.insert(out, {
			p0,
			p0 + px(a.RightTangent, size),
			p3 + px(b.LeftTangent, size),
			p3,
			ua = a,
			ub = b,
		})
	end
	return out, size
end
local function bezier(seg, t)
	local u = 1 - t
	return seg[1] * (u * u * u) + seg[2] * (3 * u * u * t) + seg[3] * (3 * u * t * t) + seg[4] * (t * t * t)
end
local function bezier_tangent(seg, t)
	local u = 1 - t
	return (seg[2] - seg[1]) * (3 * u * u) + (seg[3] - seg[2]) * (6 * u * t) + (seg[4] - seg[3]) * (3 * t * t)
end
local function to_udim(_, v)
	return UDim2.fromOffset(v.X, v.Y)
end
local STEPS = 24
local function lengths(segs)
	local table_ = {}
	local total = 0
	for i, seg in ipairs(segs) do
		local prev = seg[1]
		for k = 1, STEPS do
			local p = bezier(seg, k / STEPS)
			total += (p - prev).Magnitude
			table.insert(table_, { total, i, k / STEPS })
			prev = p
		end
	end
	return table_, total
end
local function at_param(segs, t)
	local n = #segs
	if n == 0 then
		return nil
	end
	t = math.clamp(t, 0, 1) * n
	local i = math.min(math.floor(t) + 1, n)
	return segs[i], t - (i - 1)
end
local function at_length(segs, t)
	local list, total = lengths(segs)
	if total <= 0 then
		return at_param(segs, t)
	end
	local want = math.clamp(t, 0, 1) * total
	local before = 0
	for i, e in ipairs(list) do
		if e[1] >= want then
			local prev = list[i - 1]
			local from = (prev and prev[2] == e[2]) and prev[3] or 0
			local f = e[1] > before and (want - before) / (e[1] - before) or 0
			return segs[e[2]], from + (e[3] - from) * f
		end
		before = e[1]
	end
	return segs[#segs], 1
end
local function point_changed(self)
	self.ControlPointChanged:Fire()
end
plain_signals("Path2D", { "ControlPointChanged" })
add(methods, "Path2D", {
	GetControlPoints = function()
		return table.clone(points_of(current()))
	end,
	GetControlPoint = function(_, i)
		local p = points_of(current())[i]
		if p == nil then
			error("no control point at index " .. tostring(i), 2)
		end
		return p
	end,
	GetMaxControlPoints = function()
		return 1024
	end,
	SetControlPoints = function(self, list)
		local s = current()
		local pts = {}
		for i, p in ipairs(list or {}) do
			if getmetatable(p) ~= PointMeta then
				error("SetControlPoints expects Path2DControlPoints", 2)
			end
			pts[i] = p
		end
		points_of(s)
		per[s].points = pts
		point_changed(self)
	end,
	InsertControlPoint = function(self, i, p)
		local pts = points_of(current())
		if getmetatable(p) ~= PointMeta then
			error("InsertControlPoint expects a Path2DControlPoint", 2)
		end
		table.insert(pts, math.clamp(i, 1, #pts + 1), p)
		point_changed(self)
	end,
	UpdateControlPoint = function(self, i, p)
		local pts = points_of(current())
		if pts[i] == nil then
			error("no control point at index " .. tostring(i), 2)
		end
		pts[i] = p
		point_changed(self)
	end,
	RemoveControlPoint = function(self, i)
		local pts = points_of(current())
		if pts[i] == nil then
			error("no control point at index " .. tostring(i), 2)
		end
		table.remove(pts, i)
		point_changed(self)
	end,
	GetPositionOnCurve = function(self, t)
		local segs, size = segments(self, current())
		local seg, u = at_param(segs, t)
		if not seg then
			local p = points_of(current())[1]
			return p and p.Position or UDim2.new()
		end
		return to_udim(self, bezier(seg, u), size)
	end,
	GetPositionOnCurveArcLength = function(self, t)
		local segs, size = segments(self, current())
		local seg, u = at_length(segs, t)
		if not seg then
			local p = points_of(current())[1]
			return p and p.Position or UDim2.new()
		end
		return to_udim(self, bezier(seg, u), size)
	end,
	GetTangentOnCurve = function(self, t)
		local segs = segments(self, current())
		local seg, u = at_param(segs, t)
		if not seg then
			return Vector2.zero
		end
		local d = bezier_tangent(seg, u)
		return d.Magnitude > 0 and d.Unit or d
	end,
	GetTangentOnCurveArcLength = function(self, t)
		local segs = segments(self, current())
		local seg, u = at_length(segs, t)
		if not seg then
			return Vector2.zero
		end
		local d = bezier_tangent(seg, u)
		return d.Magnitude > 0 and d.Unit or d
	end,
	GetLength = function(self)
		local _, total = lengths((segments(self, current())))
		return total
	end,
	GetBoundingRect = function(self)
		local segs, size = segments(self, current())
		local pts = points_of(current())
		if #pts == 0 then
			return Rect.new(0, 0, 0, 0)
		end
		local lo = px(pts[1].Position, size)
		local hi = lo
		for _, seg in ipairs(segs) do
			for k = 0, STEPS do
				local p = bezier(seg, k / STEPS)
				lo = lo:Min(p)
				hi = hi:Max(p)
			end
		end
		return Rect.new(lo, hi)
	end,
})

------------------------------------------------------------------------------
-- Animation
------------------------------------------------------------------------------

add(methods, "AnimationTrack", {
	GetParameter = function(_, key)
		return own(current(), "params", function()
			return {}
		end)[key]
	end,
	SetParameter = function(_, key, value)
		own(current(), "params", function()
			return {}
		end)[key] = value
	end,
	GetParameterDefaults = function(self)
		local ok, anim = pcall(function()
			return self.Animation
		end)
		local graph = ok and typeof(anim) == "Instance" and anim:FindFirstChildWhichIsA("AnimationGraphDefinition")
		return graph and graph:GetAttributes() or {}
	end,
})

plain_signals("AnimationNodeDefinition", { "InputPinsChanged" })
local function pins(s)
	return own(s, "pins", function()
		return {}
	end)
end
add(getters, "AnimationNodeDefinition", {
	NodeId = function(self, s)
		return own(s, "id", function()
			return game:GetService("HttpService"):GenerateGUID(false)
		end)
	end,
})
add(methods, "AnimationNodeDefinition", {
	AddInputPin = function(self, name)
		table.insert(pins(current()), tostring(name))
		self.InputPinsChanged:Fire()
	end,
	RemoveInputPin = function(self, name)
		local list = pins(current())
		local i = table.find(list, name)
		if i then
			table.remove(list, i)
			self.InputPinsChanged:Fire()
		end
	end,
	GetOrderedInputPinNames = function()
		return table.clone(pins(current()))
	end,
	SetOrderedInputPinNames = function(self, list)
		local s = current()
		local copy = {}
		for i, v in ipairs(list or {}) do
			copy[i] = tostring(v)
		end
		pins(s)
		per[s].pins = copy
		self.InputPinsChanged:Fire()
	end,
})
add(getters, "AnimationValueNodeDefinition", {
	NodeId = function(_, s)
		return own(s, "id", function()
			return game:GetService("HttpService"):GenerateGUID(false)
		end)
	end,
})

service_methods("AnimationClipProvider", {
	GetAnimationsAsync = function()
		return P.empty_pages()
	end,
	RegisterActiveAnimationClip = function(_, clip)
		if typeof(clip) ~= "Instance" or not clip:IsA("AnimationClip") then
			error("RegisterActiveAnimationClip expects an AnimationClip", 2)
		end
		return L.register_sequence(clip)
	end,
	GetAnimatedImageClipsAsync = function()
		return {}
	end,
	GetAnimatedImageClipsChangedSignal = function()
		return new_signal()
	end,
	GetAnimatedImageClipFramesAsync = function()
		return {}
	end,
	GetAnimatedImageFrameIndexAtTimeAsync = function()
		return 1
	end,
	AddAnimatedImageClipAsync = function()
		error("animated image clips aren't available in playlibre", 2)
	end,
	GetClipEvaluatorAsync = function()
		error("clip evaluators aren't available in playlibre", 2)
	end,
})

local R15 = {
	"Root", "Waist", "Neck", "LeftShoulder", "LeftElbow", "LeftWrist", "RightShoulder", "RightElbow",
	"RightWrist", "LeftHip", "LeftKnee", "LeftAnkle", "RightHip", "RightKnee", "RightAnkle",
}
local ALL_JOINTS = {
	"Root", "Waist", "Spine", "Chest", "Neck", "HeadBase", "LeftClavicle", "LeftShoulder", "LeftElbow",
	"LeftWrist", "RightClavicle", "RightShoulder", "RightElbow", "RightWrist", "LeftHip", "LeftKnee",
	"LeftAnkle", "LeftToeBase", "RightHip", "RightKnee", "RightAnkle", "RightToeBase",
}
local BODY_JOINT = {
	lowertorso = "Root", uppertorso = "Waist", head = "Neck",
	leftupperarm = "LeftShoulder", leftlowerarm = "LeftElbow", lefthand = "LeftWrist",
	rightupperarm = "RightShoulder", rightlowerarm = "RightElbow", righthand = "RightWrist",
	leftupperleg = "LeftHip", leftlowerleg = "LeftKnee", leftfoot = "LeftAnkle",
	rightupperleg = "RightHip", rightlowerleg = "RightKnee", rightfoot = "RightAnkle",
}
add(methods, "HumanoidRigDescription", {
	GetJointNames = function()
		return table.clone(ALL_JOINTS)
	end,
	GetR15JointNames = function()
		return table.clone(R15)
	end,
	GetR6JointNames = function()
		return { "Root", "Neck", "LeftShoulder", "RightShoulder", "LeftHip", "RightHip" }
	end,
	GetJointFromName = function(self, name)
		local low = string.lower(tostring(name))
		local joint = BODY_JOINT[low]
		if not joint then
			for _, j in ipairs(ALL_JOINTS) do
				if string.lower(j) == low then
					joint = j
				end
			end
		end
		if not joint then
			return nil
		end
		return self[joint]
	end,
})

local function world_cframe(x)
	if x:IsA("Attachment") or x:IsA("Bone") then
		return x.WorldCFrame
	elseif x:IsA("BasePart") then
		return x.CFrame
	end
	return nil
end

local function chain(ik)
	local root, tip = ik.ChainRoot, ik.EndEffector
	if typeof(root) ~= "Instance" or typeof(tip) ~= "Instance" then
		return {}
	end
	local list = {}
	local x = tip
	while x do
		local cf = world_cframe(x)
		if cf then
			table.insert(list, 1, { x, cf })
		end
		if x == root then
			break
		end
		local parent = x.Parent
		if x:IsA("BasePart") then
			local model = x:FindFirstAncestorOfClass("Model")
			local found
			for _, d in ipairs(model and model:GetDescendants() or {}) do
				if d:IsA("Motor6D") and d.Part1 == x then
					found = d.Part0
					break
				end
			end
			parent = found
		end
		x = parent
	end
	if list[1] == nil or list[1][1] ~= root then
		return {}
	end
	return list
end

local function raw_target(self)
	local t = self.Target
	local base
	if typeof(t) == "Instance" then
		if t:IsA("Model") then
			base = t:GetPivot()
		else
			base = world_cframe(t)
		end
	end
	if not base then
		return nil
	end
	local ok, offset = pcall(function()
		return self.Offset
	end)
	return ok and typeof(offset) == "CFrame" and base * offset or base
end

local function motor_of(part)
	local model = part:FindFirstAncestorOfClass("Model")
	for _, d in ipairs(model and model:GetDescendants() or {}) do
		if d:IsA("Motor6D") and d.Part1 == part and d.Enabled and typeof(d.Part0) == "Instance" then
			return d
		end
	end
	return nil
end

local function links(ik, s)
	local root, tip = ik.ChainRoot, ik.EndEffector
	if typeof(root) ~= "Instance" or typeof(tip) ~= "Instance" or not root:IsA("BasePart") then
		return nil
	end
	local part = tip
	if not tip:IsA("BasePart") then
		part = tip:FindFirstAncestorWhichIsA("BasePart")
		if not part then
			return nil
		end
	end
	local cached = s.links
	if cached and cached.root == root and cached.tip == tip and cached.part == part then
		local ok = true
		for _, m in ipairs(cached) do
			if m.Parent == nil or not m.Enabled then
				ok = false
				break
			end
		end
		if ok then
			return cached
		end
	end
	local list = { root = root, tip = tip, part = part }
	local x = part
	local seen = {}
	while x and not seen[x] do
		seen[x] = true
		local m = motor_of(x)
		if x == root then
			if m then
				table.insert(list, 1, m)
			end
			break
		end
		if not m then
			return nil
		end
		table.insert(list, 1, m)
		x = m.Part0
	end
	if x ~= root or #list == 0 then
		return nil
	end
	s.links = list
	return list
end

local IK = setmetatable({}, { __mode = "k" })
local posed = setmetatable({}, { __mode = "k" })
local stepping = false

local function turn_between(a, b)
	local axis = a:Cross(b)
	local len = axis.Magnitude
	if len < 1e-6 then
		return nil
	end
	return CFrame.fromAxisAngle(axis / len, math.atan2(len, a:Dot(b)))
end

local function solve(ik, list, goal, kind)
	local n = #list
	local turns, c0, c1 = {}, {}, {}
	for i, m in ipairs(list) do
		turns[i] = CFrame.new()
		c0[i] = m.C0
		c1[i] = m.C1:Inverse()
	end
	local base = list[1].Part0.CFrame
	local tip = list.tip
	local last = list[n].Part1
	local offset = tip == last and CFrame.new() or last.CFrame:ToObjectSpace(world_cframe(tip) or last.CFrame)
	local frames = {}
	local function fk()
		local at = base
		for i = 1, n do
			frames[i] = at * c0[i]
			at = frames[i] * turns[i] * c1[i]
		end
		return at * offset
	end
	local function turn(i, w)
		local f = frames[i].Rotation
		turns[i] = f:Inverse() * w * f * turns[i]
	end
	local function reach(i, to, last)
		local e = fk()
		local from = last and frames[last].Position or e.Position
		local pivot = frames[i].Position
		local w = turn_between(from - pivot, to - pivot)
		if w then
			turn(i, w)
		end
	end
	local function face(i)
		local e = fk()
		turn(i, goal.Rotation * e.Rotation:Inverse())
	end
	local function look(i)
		local e = fk()
		local to = goal.Position - e.Position
		if to.Magnitude < 1e-4 then
			return
		end
		local w = turn_between(e.LookVector, to.Unit)
		if w then
			turn(i, w)
		end
	end
	local pole = ik.Pole
	local pole_at = n > 1 and typeof(pole) == "Instance" and world_cframe(pole)
	local function bend(last)
		local e = fk()
		local pivot = frames[1].Position
		local axis = (last and frames[last].Position or e.Position) - pivot
		if axis.Magnitude < 1e-4 then
			return
		end
		axis = axis.Unit
		local function flat(v)
			return v - axis * v:Dot(axis)
		end
		local a, b = flat(frames[2].Position - pivot), flat(pole_at.Position - pivot)
		if a.Magnitude < 1e-4 or b.Magnitude < 1e-4 then
			return
		end
		local w = turn_between(a.Unit, b.Unit)
		if w then
			turn(1, w)
		end
	end
	if kind == "Rotation" then
		face(n)
	elseif kind == "LookAt" then
		for _ = 1, 8 do
			for i = n, 1, -1 do
				look(i)
			end
		end
	else
		local orient = kind == "Transform" and n > 1
		local to = orient and (goal * (c1[n] * offset):Inverse()).Position or goal.Position
		local last = orient and n or nil
		for _ = 1, 12 do
			if pole_at then
				bend(last)
			end
			for i = orient and n - 1 or n, 1, -1 do
				reach(i, to, last)
			end
		end
		if orient then
			face(n)
		end
	end
	return turns
end

local function body_joint(m)
	if not BODY_JOINT[string.lower(m.Name)] and not table.find(ALL_JOINTS, m.Name) then
		return false
	end
	local model = m:FindFirstAncestorOfClass("Model")
	return model ~= nil and model:FindFirstChildOfClass("Humanoid") ~= nil
end

local function step_all(dt)
	local list = {}
	for s, ik in pairs(IK) do
		if ik.Parent == nil then
			s.smoothed = nil
		elseif ik.Enabled and ik.Weight > 0 and ik:IsDescendantOf(workspace) then
			table.insert(list, { ik = ik, s = s, priority = ik.Priority })
		end
	end
	table.sort(list, function(a, b)
		return a.priority < b.priority
	end)
	local written = {}
	for _, item in ipairs(list) do
		local ik, s = item.ik, item.s
		local raw = raw_target(ik)
		local motors = raw and links(ik, s)
		if motors then
			local time = ik.SmoothTime
			local goal = raw
			if s.smoothed and time > 0 then
				goal = s.smoothed:Lerp(raw, 1 - math.exp(-dt / time))
			end
			s.smoothed = goal
			local kind = ik.Type
			kind = typeof(kind) == "EnumItem" and kind.Name or tostring(kind)
			local turns = solve(ik, motors, goal, kind)
			local w = math.clamp(ik.Weight, 0, 1)
			for i, m in ipairs(motors) do
				local t = w < 1 and (written[m] or CFrame.new()):Lerp(turns[i], w) or turns[i]
				written[m] = t
				m.Transform = t
			end
		else
			s.smoothed = nil
		end
	end
	for m in pairs(posed) do
		if not written[m] then
			posed[m] = nil
			if m.Parent and not body_joint(m) then
				m.Transform = CFrame.new()
			end
		end
	end
	for m in pairs(written) do
		posed[m] = true
	end
end

local function track(key)
	return function(self, v, s)
		s.values[key] = v == nil and NIL or v
		s.links = nil
		IK[s] = self
		if not stepping then
			stepping = true
			game:GetService("RunService").Heartbeat:Connect(step_all)
		end
	end
end
add(setters, "IKControl", {
	ChainRoot = track("ChainRoot"),
	EndEffector = track("EndEffector"),
	Target = track("Target"),
	Pole = track("Pole"),
	Enabled = track("Enabled"),
})

add(methods, "IKControl", {
	GetChainCount = function(self)
		return math.max(#chain(self) - 1, 0)
	end,
	GetChainLength = function(self)
		local list = chain(self)
		local total = 0
		for i = 2, #list do
			total += (list[i][2].Position - list[i - 1][2].Position).Magnitude
		end
		return total
	end,
	GetNodeWorldCFrame = function(self, i)
		local node = chain(self)[i]
		return node and node[2] or CFrame.new()
	end,
	GetNodeLocalCFrame = function(self, i)
		local list = chain(self)
		local node = list[i]
		if not node then
			return CFrame.new()
		end
		local parent = list[i - 1]
		return parent and parent[2]:ToObjectSpace(node[2]) or node[2]
	end,
	GetRawFinalTarget = function(self)
		return raw_target(self) or CFrame.new()
	end,
	GetSmoothedFinalTarget = function(self)
		local s = current()
		return s and s.smoothed or raw_target(self) or CFrame.new()
	end,
})

------------------------------------------------------------------------------
-- Instances
------------------------------------------------------------------------------

local function parse_value(text)
	text = string.gsub(text, "^%s*(.-)%s*$", "%1")
	local quoted = string.match(text, '^"(.*)"$') or string.match(text, "^'(.*)'$")
	if quoted then
		return quoted
	end
	if text == "true" then
		return true
	elseif text == "false" then
		return false
	end
	local n = tonumber(text)
	if n then
		return n
	end
	return text
end

local function same(v, want)
	if v == want then
		return true
	end
	if typeof(v) == "EnumItem" and type(want) == "string" then
		return v.Name == want
	end
	if type(want) == "string" and type(v) ~= "string" and v ~= nil then
		return tostring(v) == want
	end
	return false
end

local parse_list

local function split_top(text, sep)
	local parts, depth, start = {}, 0, 1
	local quote
	for i = 1, #text do
		local c = string.sub(text, i, i)
		if quote then
			if c == quote then
				quote = nil
			end
		elseif c == '"' or c == "'" then
			quote = c
		elseif c == "(" or c == "[" then
			depth += 1
		elseif c == ")" or c == "]" then
			depth -= 1
		elseif c == sep and depth == 0 then
			table.insert(parts, string.sub(text, start, i - 1))
			start = i + 1
		end
	end
	table.insert(parts, string.sub(text, start))
	return parts
end

local function parse_compound(text)
	local tests = {}
	local i = 1
	local n = #text
	while i <= n do
		local c = string.sub(text, i, i)
		if c == "." or c == "#" then
			local name, e = string.match(text, "^([%w_%-]+)()", i + 1)
			if not name then
				error("bad selector near '" .. string.sub(text, i) .. "'", 0)
			end
			if c == "." then
				table.insert(tests, function(x)
					return x:HasTag(name)
				end)
			else
				table.insert(tests, function(x)
					return x.Name == name
				end)
			end
			i = e
		elseif c == "[" then
			local close = string.find(text, "]", i, true)
			if not close then
				error("missing ] in selector", 0)
			end
			local body = string.sub(text, i + 1, close - 1)
			local key, op, value = string.match(body, "^%s*([^=<>]-)%s*([<>]=?)%s*(.-)%s*$")
			if not key then
				key, op, value = string.match(body, "^%s*([^=<>]-)%s*(=)%s*(.-)%s*$")
			end
			if not key then
				key = string.match(body, "^%s*(.-)%s*$")
			end
			local attr = string.sub(key, 1, 1) == "$"
			if attr then
				key = string.sub(key, 2)
			end
			local want = value and parse_value(value)
			table.insert(tests, function(x)
				local v
				if attr then
					v = x:GetAttribute(key)
				else
					local ok, got = pcall(function()
						return x[key]
					end)
					if not ok then
						return false
					end
					v = got
				end
				if value == nil then
					return v ~= nil
				end
				if op == "=" then
					return same(v, want)
				end
				if type(v) ~= "number" or type(want) ~= "number" then
					return false
				end
				if op == ">" then
					return v > want
				elseif op == "<" then
					return v < want
				elseif op == ">=" then
					return v >= want
				end
				return v <= want
			end)
			i = close + 1
		elseif c == ":" then
			local name, e = string.match(text, "^([%w%-]+)%(()", i + 1)
			if not name then
				error("bad selector near '" .. string.sub(text, i) .. "'", 0)
			end
			local depth, j = 1, e
			while j <= n and depth > 0 do
				local d = string.sub(text, j, j)
				if d == "(" then
					depth += 1
				elseif d == ")" then
					depth -= 1
				end
				j += 1
			end
			local inner = string.sub(text, e, j - 2)
			if name == "not" then
				local list = parse_list(inner)
				table.insert(tests, function(x)
					for _, sel in ipairs(list) do
						if sel.matches(x) then
							return false
						end
					end
					return true
				end)
			elseif name == "has" then
				local list = parse_list(inner)
				table.insert(tests, function(x)
					for _, sel in ipairs(list) do
						if #sel.run(x, true) > 0 then
							return true
						end
					end
					return false
				end)
			elseif name == "in-radius" then
				local r, rest = string.match(inner, "^%s*([%d%.]+)%s*,(.*)$")
				local radius = tonumber(r) or 0
				local list = parse_list(rest or "")
				table.insert(tests, function(x)
					local ok, at = pcall(function()
						return x:GetPivot().Position
					end)
					if not ok then
						return false
					end
					for _, sel in ipairs(list) do
						for _, other in ipairs(sel.run(game, false)) do
							local ok2, there = pcall(function()
								return other:GetPivot().Position
							end)
							if ok2 and other ~= x and (there - at).Magnitude <= radius then
								return true
							end
						end
					end
					return false
				end)
			else
				error("unknown selector :" .. name, 0)
			end
			i = j
		else
			local name, e = string.match(text, "^([%a_][%w_]*)()", i)
			if not name then
				error("bad selector near '" .. string.sub(text, i) .. "'", 0)
			end
			table.insert(tests, function(x)
				return x:IsA(name)
			end)
			i = e
		end
	end
	return function(x)
		for _, t in ipairs(tests) do
			if not t(x) then
				return false
			end
		end
		return true
	end
end

local function tokens(text)
	local out = {}
	local i, n = 1, #text
	local buf = ""
	local depth = 0
	local function flush()
		if buf ~= "" then
			table.insert(out, buf)
			buf = ""
		end
	end
	while i <= n do
		local c = string.sub(text, i, i)
		if depth == 0 and c == ">" then
			flush()
			if string.sub(text, i + 1, i + 1) == ">" then
				table.insert(out, ">>")
				i += 2
			else
				table.insert(out, ">")
				i += 1
			end
		elseif depth == 0 and string.match(c, "%s") then
			flush()
			i += 1
		else
			if c == "(" or c == "[" then
				depth += 1
			elseif c == ")" or c == "]" then
				depth -= 1
			end
			buf ..= c
			i += 1
		end
	end
	flush()
	return out
end

local function parse_complex(text)
	local steps = {}
	local mode = ">>"
	for _, t in ipairs(tokens(text)) do
		if t == ">" or t == ">>" then
			mode = t
		else
			table.insert(steps, { mode, parse_compound(t) })
			mode = ">>"
		end
	end
	local sel = {}
	function sel.run(root, _)
		local set = { root }
		for _, step in ipairs(steps) do
			local next_set, seen = {}, {}
			for _, base in ipairs(set) do
				local pool = step[1] == ">" and base:GetChildren() or base:GetDescendants()
				for _, x in ipairs(pool) do
					if not seen[x] and step[2](x) then
						seen[x] = true
						table.insert(next_set, x)
					end
				end
			end
			set = next_set
		end
		return set
	end
	function sel.matches(x)
		if #steps == 0 then
			return false
		end
		local function back(node, k)
			if not steps[k][2](node) then
				return false
			end
			if k == 1 then
				return true
			end
			if steps[k][1] == ">" then
				local p = node.Parent
				return p ~= nil and back(p, k - 1)
			end
			local p = node.Parent
			while p do
				if back(p, k - 1) then
					return true
				end
				p = p.Parent
			end
			return false
		end
		return back(x, #steps)
	end
	return sel
end

parse_list = function(text)
	local list = {}
	for _, part in ipairs(split_top(text, ",")) do
		if string.match(part, "%S") then
			table.insert(list, parse_complex(part))
		end
	end
	return list
end

add(methods, "Instance", {
	QueryDescendants = function(self, selector)
		if type(selector) ~= "string" then
			error("QueryDescendants expects a string", 2)
		end
		local ok, list = pcall(parse_list, selector)
		if not ok then
			error(list, 2)
		end
		local out, seen = {}, {}
		for _, sel in ipairs(list) do
			for _, x in ipairs(sel.run(self, false)) do
				if not seen[x] then
					seen[x] = true
					table.insert(out, x)
				end
			end
		end
		return out
	end,
})

local RUN_CALLBACKS = {
	OnHeartbeat = "Heartbeat",
	OnPreRender = "PreRender",
	OnPreAnimation = "PreAnimation",
	OnPreSimulation = "PreSimulation",
	OnPostSimulation = "PostSimulation",
}
local collections = setmetatable({}, { __mode = "k" })
local function create_collection(query, root)
	if type(query) ~= "string" then
		error("CreateCollection expects a query string", 3)
	end
	local ok, list = pcall(parse_list, query)
	if not ok then
		error(list, 3)
	end
	root = root or workspace
	local members, order = {}, {}
	local callbacks = {}
	local per_member = {}
	local enabled = true
	local dead = false
	local conns = {}
	local c = {}
	local function matches(x)
		for _, sel in ipairs(list) do
			if sel.matches(x) then
				return x:IsDescendantOf(root)
			end
		end
		return false
	end
	local function hook(x, name, fn)
		local key = string.sub(name, 3)
		local ok2, sig = pcall(function()
			return x[key]
		end)
		if ok2 and (typeof(sig) == "RBXScriptSignal" or (type(sig) == "table" and type(sig.Connect) == "function")) then
			table.insert(per_member[x], sig:Connect(function(...)
				if members[x] then
					fn(x, ...)
				end
			end))
		end
	end
	local function hook_changes(x, kind, name, fn)
		local ok2, sig = pcall(function()
			if kind == "property" then
				return x:GetPropertyChangedSignal(name)
			end
			return x:GetAttributeChangedSignal(name)
		end)
		if ok2 and sig then
			table.insert(per_member[x], sig:Connect(function()
				if members[x] then
					fn(x)
				end
			end))
		end
	end
	local function connect_member(x)
		per_member[x] = {}
		for name, fn in pairs(callbacks) do
			if type(fn) == "function" and name ~= "OnAdded" and name ~= "OnRemoved" and not RUN_CALLBACKS[name] then
				hook(x, name, fn)
			end
		end
		for name, fn in pairs(c.OnPropertyChanged._fns) do
			hook_changes(x, "property", name, fn)
		end
		for name, fn in pairs(c.OnAttributeChanged._fns) do
			hook_changes(x, "attribute", name, fn)
		end
	end
	local function add_member(x)
		if members[x] then
			return
		end
		if callbacks.OnAdded then
			callbacks.OnAdded(x)
		end
		members[x] = true
		table.insert(order, x)
		collections[x] = collections[x] or setmetatable({}, { __mode = "k" })
		collections[x][c] = true
		connect_member(x)
	end
	local function remove_member(x)
		if not members[x] then
			return
		end
		members[x] = nil
		local i = table.find(order, x)
		if i then
			table.remove(order, i)
		end
		for _, conn in ipairs(per_member[x] or {}) do
			conn:Disconnect()
		end
		per_member[x] = nil
		if collections[x] then
			collections[x][c] = nil
		end
		if callbacks.OnRemoved then
			callbacks.OnRemoved(x)
		end
	end
	local function recheck(x)
		if not enabled or dead then
			return
		end
		if matches(x) then
			add_member(x)
		else
			remove_member(x)
		end
	end
	local function scan()
		for _, x in ipairs(table.clone(order)) do
			recheck(x)
		end
		for _, x in ipairs(root:GetDescendants()) do
			recheck(x)
		end
	end
	local function stop()
		for _, x in ipairs(table.clone(order)) do
			remove_member(x)
		end
	end
	local function on_changed_table(kind)
		local fns = {}
		return setmetatable({ _fns = fns }, {
			__newindex = function(_, name, fn)
				if fns[name] then
					error(kind .. "." .. tostring(name) .. " can only be assigned once", 2)
				end
				fns[name] = fn
				for _, x in ipairs(order) do
					hook_changes(x, kind == "OnPropertyChanged" and "property" or "attribute", name, fn)
				end
			end,
			__index = function(_, name)
				return fns[name]
			end,
		})
	end
	local data = {
		OnPropertyChanged = on_changed_table("OnPropertyChanged"),
		OnAttributeChanged = on_changed_table("OnAttributeChanged"),
	}
	setmetatable(c, {
		__type = "Collection",
		__tostring = function()
			return "Collection(" .. query .. ")"
		end,
		__index = function(_, k)
			if k == "Enabled" then
				return enabled
			elseif k == "Query" then
				return query
			elseif k == "Root" then
				return root
			elseif k == "OnPropertyChanged" or k == "OnAttributeChanged" then
				return data[k]
			elseif k == "GetCount" then
				return function()
					return #order
				end
			elseif k == "ForEach" then
				return function(_, fn)
					for _, x in ipairs(table.clone(order)) do
						if members[x] then
							fn(x)
						end
					end
				end
			elseif k == "Destroy" then
				return function()
					if dead then
						return
					end
					stop()
					dead = true
					for _, conn in ipairs(conns) do
						conn:Disconnect()
					end
				end
			end
			return callbacks[k]
		end,
		__newindex = function(_, k, v)
			if k == "Enabled" then
				v = v and true or false
				if v ~= enabled then
					enabled = v
					if v then
						scan()
					else
						stop()
					end
				end
				return
			end
			if type(k) ~= "string" or string.sub(k, 1, 2) ~= "On" or type(v) ~= "function" then
				error(tostring(k) .. " is not a valid member of Collection", 2)
			end
			if callbacks[k] then
				error(k .. " can only be assigned once", 2)
			end
			callbacks[k] = v
			if k == "OnAdded" then
				for _, x in ipairs(table.clone(order)) do
					v(x)
				end
			elseif RUN_CALLBACKS[k] then
				table.insert(conns, game:GetService("RunService")[RUN_CALLBACKS[k]]:Connect(function(dt)
					for _, x in ipairs(table.clone(order)) do
						if members[x] then
							v(x, dt)
						end
					end
				end))
			elseif k ~= "OnRemoved" then
				for _, x in ipairs(order) do
					hook(x, k, v)
				end
			end
		end,
	})
	table.insert(conns, root.DescendantAdded:Connect(recheck))
	table.insert(conns, root.DescendantRemoving:Connect(remove_member))
	table.insert(conns, root.Destroying:Connect(function()
		c:Destroy()
	end))
	for tag in string.gmatch(query, "%.([%w_%-]+)") do
		local cs = game:GetService("CollectionService")
		table.insert(conns, cs:GetInstanceAddedSignal(tag):Connect(recheck))
		table.insert(conns, cs:GetInstanceRemovedSignal(tag):Connect(recheck))
	end
	local since = 0
	table.insert(conns, game:GetService("RunService").Heartbeat:Connect(function(dt)
		since += dt
		if since >= 0.5 then
			since = 0
			scan()
		end
	end))
	scan()
	return c
end
service_methods("CollectionService", {
	CreateCollection = function(_, query, root)
		return create_collection(query, root)
	end,
	GetCollections = function(_, x)
		local out = {}
		for c in pairs(collections[x] or {}) do
			table.insert(out, c)
		end
		return out
	end,
})

plain_signals("DataModel", { "ServerLowMemoryWarning", "ServerRestartScheduled", "Close", "ServiceAdded", "ServiceRemoving" })

add(methods, "TeleportOptions", {
	SetTeleportData = function(_, data)
		own(current(), "box", function()
			return {}
		end).data = data
	end,
	GetTeleportData = function()
		local box = per[current()] and per[current()].box
		return box and box.data
	end,
})
add(props, "TeleportOptions", { ForcePublicServer = false })

add(methods, "Motor", {
	SetDesiredAngle = function(self, angle)
		self.DesiredAngle = angle
	end,
})

add(methods, "BasePart", {
	AngularAccelerationToTorque = function(self, alpha, omega)
		local mass = self.AssemblyMass
		local size = self.Size
		local i = Vector3.new(size.Y ^ 2 + size.Z ^ 2, size.X ^ 2 + size.Z ^ 2, size.X ^ 2 + size.Y ^ 2) * (mass / 12)
		omega = omega or Vector3.zero
		local cf = self.CFrame
		local a, w = cf:VectorToObjectSpace(alpha), cf:VectorToObjectSpace(omega)
		local t = i * a + w:Cross(i * w)
		return cf:VectorToWorldSpace(t)
	end,
	TorqueToAngularAcceleration = function(self, torque, omega)
		local mass = self.AssemblyMass
		local size = self.Size
		local i = Vector3.new(size.Y ^ 2 + size.Z ^ 2, size.X ^ 2 + size.Z ^ 2, size.X ^ 2 + size.Y ^ 2) * (mass / 12)
		omega = omega or Vector3.zero
		local cf = self.CFrame
		local t, w = cf:VectorToObjectSpace(torque), cf:VectorToObjectSpace(omega)
		local a = (t - w:Cross(i * w)) / i:Max(Vector3.one * 1e-6)
		return cf:VectorToWorldSpace(a)
	end,
	BindToCollisionSummaries = function(self, callback)
		return game:GetService("RunService").Heartbeat:Connect(function()
			local touching = self:GetTouchingParts()
			if #touching > 0 then
				local list = {}
				for _, other in ipairs(touching) do
					table.insert(list, { Instance = other })
				end
				callback(list)
			end
		end)
	end,
})

add(methods, "PlayerGui", {
	GetGuiObjectsAtPosition = function(self, x, y)
		return L.gui_at(self, x, y)
	end,
})

add(methods, "ScrollingFrame", {
	GetScrollVelocity = function()
		return Vector2.zero
	end,
	ResetScrollVelocity = function() end,
})

plain_signals("GuiButton", { "SecondaryActivated" })
plain_signals("ProximityPrompt", { "IndicatorShown", "IndicatorHidden" })
service_signals("ProximityPromptService", { "IndicatorShown", "IndicatorHidden" })
for _, c in ipairs({ "HandleAdornment", "Handles", "ArcHandles" }) do
	plain_signals(c, { "MouseButton1Down", "MouseButton1Up", "MouseEnter", "MouseLeave" })
end
plain_signals("Handles", { "MouseDrag" })
plain_signals("ArcHandles", { "MouseDrag" })
plain_signals("SensorBase", { "OnSensorOutputChanged" })
plain_signals("SkateboardController", { "AxisChanged" })
plain_signals("HumanoidDescription", { "EmotesChanged", "EquippedEmotesChanged" })
local described = methods.HumanoidDescription or {}
for name, event in pairs({ SetEmotes = "EmotesChanged", AddEmote = "EmotesChanged", RemoveEmote = "EmotesChanged", SetEquippedEmotes = "EquippedEmotesChanged" }) do
	local old = described[name]
	if old then
		described[name] = function(self, ...)
			local r = table.pack(old(self, ...))
			self[event]:Fire(name == "SetEquippedEmotes" and self:GetEquippedEmotes() or self:GetEmotes())
			return table.unpack(r, 1, r.n)
		end
	end
end

------------------------------------------------------------------------------
-- Players and characters
------------------------------------------------------------------------------

add(methods, "Player", {
	Move = function(self, direction, relative)
		local c = self.Character
		local h = c and c:FindFirstChildOfClass("Humanoid")
		if h then
			h:Move(direction, relative)
		end
	end,
	GetCameraState = function()
		local cam = workspace.CurrentCamera
		return cam and { CFrame = cam.CFrame, Focus = cam.Focus, FieldOfView = cam.FieldOfView } or {}
	end,
	AddReplicationFocus = function(self, part)
		own(current(), "focus", function()
			return {}
		end)[part] = true
	end,
	RemoveReplicationFocus = function(self, part)
		local t = per[current()] and per[current()].focus
		if t then
			t[part] = nil
		end
	end,
	PromptAgeCheck = function() end,
	ClearCachedAvatarAppearance = function() end,
	LoadCharacterWithAvatarRules = function(self)
		self:LoadCharacter()
	end,
})

add(methods, "Humanoid", {
	ApplyAvatarRules = function() end,
	GetCanCollideOnDeath = function()
		return false
	end,
	GetRelativeVelocityAtFloor = function(self)
		local root = self.RootPart
		if not root then
			return Vector3.zero
		end
		local v = root.AssemblyLinearVelocity
		local ray = RaycastParams.new()
		ray.FilterDescendantsInstances = { self.Parent }
		ray.FilterType = Enum.RaycastFilterType.Exclude
		local hit = workspace:Raycast(root.Position, Vector3.new(0, -(self.HipHeight + root.Size.Y / 2 + 1.5), 0), ray)
		if hit and hit.Instance then
			v -= hit.Instance:GetVelocityAtPosition(hit.Position)
		end
		return v
	end,
})

for _, c in ipairs({ "AccessoryDescription", "MakeupDescription" }) do
	add(methods, c, {
		GetAppliedInstance = function(self)
			local desc = self.Parent
			local humanoid = desc and desc.Parent
			if not (humanoid and humanoid:IsA("Humanoid")) then
				return nil
			end
			local character = humanoid.Parent
			local id = tostring(self.AssetId)
			for _, x in ipairs(character and character:GetChildren() or {}) do
				if x:IsA("Accessory") and x:GetAttribute("AssetId") == id then
					return x
				end
			end
			return nil
		end,
	})
end

add(methods, "DigitsRigDescription", (function()
	local function store(s)
		return own(s, "digits", function()
			return { control = {}, tip = {} }
		end)
	end
	return {
		GetFingerControl = function(_, finger)
			return store(current()).control[finger] or 0
		end,
		SetFingerControl = function(_, finger, value)
			store(current()).control[finger] = value
		end,
		GetFingerTip = function(_, finger)
			return store(current()).tip[finger]
		end,
		SetFingerTip = function(_, finger, value)
			store(current()).tip[finger] = value
		end,
	}
end)())

add(methods, "Dialog", {
	GetCurrentPlayers = function()
		return {}
	end,
})

plain_signals("Controller", { "ButtonChanged" })
add(methods, "Controller", {
	BindButton = function(_, button, caption)
		own(current(), "binds", function()
			return {}
		end)[button] = { caption = caption, down = false }
	end,
	UnbindButton = function(_, button)
		local t = per[current()] and per[current()].binds
		if t then
			t[button] = nil
		end
	end,
	GetButton = function(_, button)
		local t = per[current()] and per[current()].binds
		return t ~= nil and t[button] ~= nil and t[button].down
	end,
})

-- The air's push on the sensor's part if it moved at `linear` and spun at
-- `angular` (radians a second) at `cframe`: force and torque, each face
-- the air meets pushed straight in by the square of how fast it meets it,
-- as the engine pushes parts with fluid forces.
add(methods, "FluidForceSensor", {
	Evaluate = function(self, linear, angular, cframe)
		local part = self.Parent
		if not (part and part:IsA("BasePart")) then
			return Vector3.zero, Vector3.zero
		end
		linear = typeof(linear) == "Vector3" and linear or part.AssemblyLinearVelocity
		angular = typeof(angular) == "Vector3" and angular or part.AssemblyAngularVelocity
		cframe = typeof(cframe) == "CFrame" and cframe or part.CFrame
		local wind, air = workspace.GlobalWind, workspace.AirDensity
		local size = part.Size
		local force, torque = Vector3.zero, Vector3.zero
		for _, face in {
			{ cframe.RightVector, size.X / 2, size.Y * size.Z },
			{ cframe.UpVector, size.Y / 2, size.X * size.Z },
			{ cframe.LookVector, size.Z / 2, size.X * size.Y },
		} do
			local n, half, area = face[1], face[2], face[3]
			local side = (linear - wind):Dot(n) >= 0 and 1 or -1
			local arm = n * (half * side)
			local meet = (linear + angular:Cross(arm) - wind):Dot(n) * side
			if meet > 1e-3 then
				local push = n * (-side * 0.5 * air * 10 * area * meet * meet)
				force += push
				torque += arm:Cross(push)
			end
		end
		return force, torque
	end,
})

add(methods, "GeneratedFolder", {
	SetPrimaryPart = function(self, part)
		self:SetAttribute("PrimaryPart", part and part.Name or nil)
	end,
})
add(methods, "ProceduralModel", {
	ForceGeneration = function() end,
	WaitForGeneration = function() end,
})

plain_signals("HapticEffect", { "Ended" })
add(methods, "HapticEffect", {
	SetWaveformKeys = function(_, keys)
		local list = {}
		for i, k in ipairs(keys or {}) do
			list[i] = k
		end
		own(current(), "wave", function()
			return {}
		end).keys = list
	end,
	GetWaveformKeys = function()
		local w = per[current()] and per[current()].wave
		return w and table.clone(w.keys) or {}
	end,
	Play = function(self)
		local s = current()
		local w = own(s, "wave", function()
			return {}
		end)
		w.run = (w.run or 0) + 1
		local run = w.run
		local keys = w.keys or {}
		local length = keys[#keys] and keys[#keys].Time or 0.2
		if self.Looped then
			return
		end
		task.delay(length, function()
			if w.run == run then
				w.run += 1
				self.Ended:Fire()
			end
		end)
	end,
	Stop = function(self)
		local w = per[current()] and per[current()].wave
		if w and w.run then
			w.run += 1
			self.Ended:Fire()
		end
	end,
})

------------------------------------------------------------------------------
-- Services
------------------------------------------------------------------------------

local MESSAGE_KINDS = { MessageOutput = print, MessageInfo = print, MessageWarning = warn }
local function log_with(kind, message, context)
	local text = tostring(message)
	if type(context) == "table" and next(context) ~= nil then
		local ok, json = pcall(function()
			return game:GetService("HttpService"):JSONEncode(context)
		end)
		if ok then
			text ..= " " .. json
		end
	end
	if kind == "MessageError" then
		error(text, 3)
	end
	(MESSAGE_KINDS[kind] or print)(text)
end

local loggers = {}
local function logger(path, name)
	local full = path and (path .. "." .. name) or name
	if loggers[full] then
		return loggers[full]
	end
	local function log(kind, message, context)
		local item = Enum.MessageType[kind]
		local p = full
		while p do
			local lg = loggers[p]
			if lg then
				lg.MessageOut:Fire(tostring(message), item, context or {})
			end
			p = string.match(p, "^(.*)%.[^%.]+$")
		end
		log_with(kind, message, context)
	end
	local obj = L.stand_in("Logger", {
		props = { Name = name, FullPath = full },
		signals = { "MessageOut" },
		methods = {
			GetLogger = function(_, child)
				return logger(full, tostring(child))
			end,
			Output = function(_, m, c)
				log("MessageOutput", m, c)
			end,
			Info = function(_, m, c)
				log("MessageInfo", m, c)
			end,
			Warn = function(_, m, c)
				log("MessageWarning", m, c)
			end,
			Error = function(_, m, c)
				log("MessageError", m, c)
			end,
			Log = function(_, kind, m, c)
				log(typeof(kind) == "EnumItem" and kind.Name or tostring(kind), m, c)
			end,
		},
	}, "logger:" .. full)
	loggers[full] = obj
	return obj
end

service_methods("LogService", {
	ClearOutput = function() end,
	GetLogger = function(_, name)
		return logger(nil, tostring(name))
	end,
	Output = function(_, m, c)
		log_with("MessageOutput", m, c)
	end,
	Info = function(_, m, c)
		log_with("MessageInfo", m, c)
	end,
	Warn = function(_, m, c)
		log_with("MessageWarning", m, c)
	end,
	Error = function(_, m, c)
		log_with("MessageError", m, c)
	end,
	Log = function(_, kind, m, c)
		log_with(typeof(kind) == "EnumItem" and kind.Name or tostring(kind), m, c)
	end,
})

service_methods("AnalyticsService", {
	GetPlayerSegmentsAsync = function()
		return {}
	end,
	LogJourneyEvent = function() end,
})

local MEMORY_CATEGORIES = {
	"Internal", "HttpCache", "Instances", "Signals", "LuaHeap", "Script", "PhysicsCollision", "PhysicsParts",
	"GraphicsSolidModels", "GraphicsMeshParts", "GraphicsParticles", "GraphicsParts", "GraphicsSpatialHash",
	"GraphicsTerrain", "GraphicsTexture", "GraphicsTextureCharacter", "Sounds", "StreamingSounds",
	"TerrainVoxels", "Gui", "Animation", "Navigation", "GeometryCSG",
}
service_methods("Stats", {
	GetMemoryCategoryNames = function()
		return table.clone(MEMORY_CATEGORIES)
	end,
	GetMemoryUsageMbAllCategories = function()
		local out = {}
		for _, name in ipairs(MEMORY_CATEGORIES) do
			out[name] = name == "LuaHeap" and collectgarbage("count") / 1024 or 0
		end
		return out
	end,
	GetHarmonyQualityLevel = function()
		return 100
	end,
	SetHarmonyMemoryTarget = function() end,
	ResetHarmonyMemoryTarget = function() end,
	-- (No memory is tracked by category: see MemoryTrackingEnabled.)
	GetMemoryUsageMbFiltered = function(_, category)
		return category == "LuaHeap" and collectgarbage("count") / 1024 or 0
	end,
	GetMemoryUsageMbAllCategoriesFiltered = function(self)
		return self:GetMemoryUsageMbAllCategories()
	end,
})

-- ConfigService: there is no page to set a game's values on yet, so a
-- snapshot holds what the server's scripts set to test with.
local testing = {}
local function snapshot()
	local values, changed = table.clone(testing), {}
	local updated = new_signal()
	return L.stand_in("ConfigSnapshot", {
		props = { ClassName = "ConfigSnapshot", Name = "ConfigSnapshot" },
		getters = {
			Error = function()
				return Enum.ConfigSnapshotErrorState.None
			end,
			Outdated = function()
				for k, v in testing do
					if values[k] ~= v then
						return true
					end
				end
				for k in values do
					if testing[k] == nil then
						return true
					end
				end
				return false
			end,
			UpdateAvailable = function()
				return updated
			end,
		},
		methods = {
			GetValue = function(_, key)
				return values[key]
			end,
			GetValueChangedSignal = function(_, key)
				changed[key] = changed[key] or new_signal()
				return changed[key]
			end,
			Refresh = function()
				local old = values
				values = table.clone(testing)
				for key, signal in changed do
					if old[key] ~= values[key] then
						signal:Fire()
					end
				end
			end,
		},
	})
end
SERVICES.ConfigService = {
	methods = {
		GetConfigAsync = snapshot,
		GetConfigForPlayerAsync = snapshot,
		SetTestingValue = function(_, key, value)
			testing[key] = value
		end,
		ClearTestingValue = function(_, key)
			testing[key] = nil
		end,
	},
}

for _, class in { "ScreenGui", "BillboardGui", "SurfaceGui" } do
	add(methods, class, {
		GetGuiObjectsAtPosition = function(self, x, y)
			return L.gui_at(self, x, y)
		end,
	})
end
add(props, "DataStoreGetOptions", { UseCache = true })
add(props, "GetTextBoundsParams", { Size = 20 })
add(props, "RayValue", { Value = Ray.new(Vector3.zero, Vector3.zero) })
add(props, "BubbleChatMessageProperties", {
	BackgroundColor3 = Color3.fromRGB(250, 250, 250),
	BackgroundTransparency = 0.1,
	TailVisible = true,
	TextColor3 = Color3.fromRGB(57, 59, 61),
	TextSize = 16,
})

service_signals("SocialService", { "ShareSheetClosed" })
service_methods("SocialService", {
	GetPartyAsync = function()
		return {}
	end,
	GetPlayersByPartyId = function()
		return {}
	end,
	GetUpcomingExperienceEventsAsync = function()
		return {}
	end,
	GetExperienceEventAsync = function(_, id)
		error("there is no experience event " .. tostring(id), 2)
	end,
	GetEventRsvpStatusAsync = function()
		return Enum.RsvpStatus.None
	end,
	PromptRsvpToEventAsync = function()
		return Enum.RsvpStatus.None
	end,
	PromptLinkSharingAsync = function()
		local s = game:GetService("SocialService")
		task.defer(function()
			s.ShareSheetClosed:Fire()
		end)
	end,
	PromptFeedbackSubmissionAsync = function() end,
	ShowSelfView = function() end,
	HideSelfView = function() end,
})

service_methods("AssetService", {
	LoadAssetAsync = function(_, id)
		return game:GetService("InsertService"):LoadAsset(id)
	end,
	CreateMeshPartAsync = function(_, content)
		local p = Instance.new("MeshPart")
		local uri = type(content) == "table" and content.Uri or tostring(content)
		p.MeshId = uri or ""
		return p
	end,
	CreateSurfaceAppearanceAsync = function(_, maps)
		local s = Instance.new("SurfaceAppearance")
		for k, v in pairs(type(maps) == "table" and maps or {}) do
			pcall(function()
				s[k] = type(v) == "table" and v.Uri or v
			end)
		end
		return s
	end,
	GetAudioMetadataAsync = function(_, ids)
		local out = {}
		for i, id in ipairs(ids or {}) do
			out[i] = { AssetId = id, Title = "", Artist = "", Duration = 0 }
		end
		return out
	end,
	SearchAudioAsync = function()
		return P.empty_pages()
	end,
	GetAssetIdsForPackageAsync = function()
		return {}
	end,
	GetComposedDecalLayers = function()
		return {}
	end,
	ComposeDecalAsync = function()
		error("composing decals isn't available in playlibre", 2)
	end,
	CreateAssetAsync = function()
		return Enum.CreateAssetResult.UnknownFailure, nil
	end,
	CreateAssetVersionAsync = function()
		return Enum.CreateAssetResult.UnknownFailure, nil
	end,
	CreateDecalAsync = function()
		error("making decals isn't available in playlibre", 2)
	end,
	CreateDataModelContentAsync = function()
		error("making content isn't available in playlibre", 2)
	end,
	SavePlaceAsync = function()
		error("saving places from scripts isn't available in playlibre", 2)
	end,
	PromptCreatePlatformContentAsync = function()
		return Enum.PromptCreateAssetResult.UploadFailed, nil
	end,
	PromptImportAnimationClipFromVideoAsync = function()
		return nil
	end,
})

service_methods("InsertService", {
	GetLatestAssetVersionAsync = function()
		return 1
	end,
})

service_methods("BadgeService", {
	GetUserBadgesAsync = function(self, user, ids)
		local out = {}
		for _, id in ipairs(ids or {}) do
			if self:UserHasBadgeAsync(user, id) then
				table.insert(out, id)
			end
		end
		return out
	end,
})

service_methods("DataStoreService", {
	SetRateLimitForRequestType = function() end,
})
add(methods, "DataStore", {
	BatchGetAsync = function(self, keys)
		local out = {}
		for _, k in ipairs(keys or {}) do
			local v = self:GetAsync(k)
			if v ~= nil then
				out[k] = v
			end
		end
		return out
	end,
})
add(methods, "DataStoreIncrementOptions", {
	SetMetadata = function(_, t)
		own(current(), "meta", function()
			return {}
		end).value = table.clone(t or {})
	end,
	GetMetadata = function()
		local m = per[current()] and per[current()].meta
		return m and table.clone(m.value) or {}
	end,
})
add(methods, "DataStoreOptions", {
	SetExperimentalFeatures = function() end,
})

service_methods("GuiService", {
	SendNotification = function()
		return game:GetService("HttpService"):GenerateGUID(false)
	end,
	DismissNotification = function()
		return true
	end,
	GetInsetArea = function()
		local cam = workspace.CurrentCamera
		local size = cam and cam.ViewportSize or Vector2.zero
		return Rect.new(0, 0, size.X, size.Y)
	end,
})

service_methods("ScriptContext", {
	EnableCoverage = function() end,
	GetCoverageStats = function()
		return {}
	end,
})

service_methods("SoundService", {
	GetMixerTime = function()
		return time()
	end,
})

service_methods("TeleportService", {
	GetPlayerPlaceInstanceAsync = function(_, user)
		for _, p in ipairs(game:GetService("Players"):GetPlayers()) do
			if p.UserId == user then
				return true, "", game.PlaceId, game.JobId
			end
		end
		return false, "the player isn't in a game", 0, ""
	end,
	PromptExperienceDetailsAsync = function() end,
})

service_methods("TextService", {
	GetTextSizeOffsetAsync = function()
		return 0
	end,
})

service_methods("TextChatService", {
	GetChatGroupsAsync = function()
		return {}
	end,
})
service_props("TextChatService", { OnBubbleAdded = NIL, OnChatWindowAdded = NIL })
service_methods("VoiceChatService", {
	GetChatGroupsAsync = function()
		return {}
	end,
})

service_signals("VRService", { "TouchpadModeChanged" })
service_methods("VRService", {
	GetTouchpadMode = function(_, pad)
		local t = own(P.slot("service:VRService"), "pads", function()
			return {}
		end)
		return t[pad] or Enum.VRTouchpadMode.Touch
	end,
	SetTouchpadMode = function(self, pad, mode)
		local t = own(P.slot("service:VRService"), "pads", function()
			return {}
		end)
		if t[pad] ~= mode then
			t[pad] = mode
			self.TouchpadModeChanged:Fire(pad, mode)
		end
	end,
	RequestNavigation = function() end,
})

service_signals("UserInputService", { "TouchDrag" })
service_methods("UserInputService", {
	GetDeviceAcceleration = function()
		return {
			UserInputType = Enum.UserInputType.Accelerometer,
			UserInputState = Enum.UserInputState.Change,
			Position = Vector3.zero,
			Delta = Vector3.zero,
			KeyCode = Enum.KeyCode.Unknown,
		}
	end,
	RecenterUserHeadCFrame = function() end,
	CreateVirtualInput = function()
		return L.stand_in("VirtualInput", {
			methods = {
				SendKey = function() end,
				SendMouseButton = function() end,
				SendMouseDelta = function() end,
				SendMousePosition = function() end,
				SendPointerAction = function() end,
				SendTextInput = function() end,
			},
		}, "virtual:" .. game:GetService("HttpService"):GenerateGUID(false))
	end,
})

local FREQUENCY = { Hz60 = 60, Hz30 = 30, Hz15 = 15, Hz10 = 10, Hz5 = 5, Hz1 = 1 }
local function fixed(fn, frequency, parallel)
	local hz = FREQUENCY[typeof(frequency) == "EnumItem" and frequency.Name or "Hz30"] or 30
	local step = 1 / hz
	local acc = 0
	return game:GetService("RunService").Heartbeat:Connect(function(dt)
		acc += dt
		local n = 0
		while acc >= step and n < 4 do
			acc -= step
			n += 1
			if parallel then
				task.desynchronize()
			end
			fn(step)
		end
		if acc >= step then
			acc = 0
		end
	end)
end
service_signals("RunService", { "Misprediction", "Rollback" })
service_methods("RunService", {
	BindToAnimation = function(_, fn, frequency)
		return fixed(fn, frequency, false)
	end,
	BindToAnimationParallel = function(_, fn, frequency)
		return fixed(fn, frequency, true)
	end,
	BindToSimulationParallel = function(_, fn, frequency)
		return fixed(fn, frequency, true)
	end,
	GetPredictionStatus = function()
		return Enum.PredictionStatus.Authoritative
	end,
	IsResimulating = function()
		return false
	end,
	SetPredictionMode = function() end,
})

local GROUP_LIMIT = 32
add(methods, "Workspace", {
	RegisterCollisionGroup = function(_, name)
		game:GetService("PhysicsService"):RegisterCollisionGroup(name)
	end,
	UnregisterCollisionGroup = function(_, name)
		game:GetService("PhysicsService"):UnregisterCollisionGroup(name)
	end,
	RenameCollisionGroup = function(_, from, to)
		game:GetService("PhysicsService"):RenameCollisionGroup(from, to)
	end,
	IsCollisionGroupRegistered = function(_, name)
		return game:GetService("PhysicsService"):IsCollisionGroupRegistered(name)
	end,
	CollisionGroupSetCollidable = function(_, a, b, on)
		game:GetService("PhysicsService"):CollisionGroupSetCollidable(a, b, on)
	end,
	CollisionGroupsAreCollidable = function(_, a, b)
		return game:GetService("PhysicsService"):CollisionGroupsAreCollidable(a, b)
	end,
	GetRegisteredCollisionGroups = function()
		return game:GetService("PhysicsService"):GetRegisteredCollisionGroups()
	end,
	GetMaxCollisionGroups = function()
		local ok, n = pcall(function()
			return game:GetService("PhysicsService"):GetMaxCollisionGroups()
		end)
		return ok and n or GROUP_LIMIT
	end,
})

add(methods, "Terrain", (function()
	local function slots(s)
		return own(s, "slots", function()
			return {}
		end)
	end
	return {
		SetMaterialSlot = function(self, index, material, variant, color)
			slots(current())[index] = { material, variant or "", color or Color3.new(1, 1, 1) }
			if typeof(material) == "EnumItem" and typeof(color) == "Color3" then
				pcall(function()
					self:SetMaterialColor(material, color)
				end)
			end
		end,
		GetMaterialSlot = function(_, index)
			local slot = slots(current())[index]
			if not slot then
				return Enum.Material.Air, "", Color3.new(1, 1, 1)
			end
			return slot[1], slot[2], slot[3]
		end,
		ResetMaterialSlot = function(_, index)
			slots(current())[index] = nil
		end,
	}
end)())

add(methods, "LocalizationTable", {
	RemoveTargetLocale = function(self, locale)
		local entries = self:GetEntries()
		for _, e in ipairs(entries) do
			if type(e.Values) == "table" then
				e.Values[locale] = nil
			end
		end
		self:SetEntries(entries)
	end,
})

add(methods, "GlobalSettings", {
	GetFFlag = function()
		return false
	end,
	GetFVariable = function()
		return ""
	end,
})

add(methods, "UserSettings", {
	Reset = function() end,
})

add(methods, "CustomLog", (function()
	local function log(s)
		return own(s, "log", function()
			return { open = false, lines = {} }
		end)
	end
	return {
		Open = function()
			log(current()).open = true
		end,
		Close = function()
			log(current()).open = false
		end,
		WriteAppend = function(_, text)
			local l = log(current())
			table.insert(l.lines, tostring(text))
		end,
		GetLogPath = function(self)
			return "logs/" .. self.Name .. ".log"
		end,
	}
end)())

add(methods, "HttpService", {
	CreateWebStreamClient = function()
		error("web stream clients aren't available in playlibre", 2)
	end,
})
service_methods("HttpService", {
	CreateWebStreamClient = function()
		error("web stream clients aren't available in playlibre", 2)
	end,
})

add(methods, "EditableImage", {
	SampleImageProjected = function()
		return {}
	end,
})

local MODEL_EXTRA = { "GetScale", "ScaleTo" }
local model_methods = methods.Model or {}
local tool_methods = {}
for _, name in ipairs(MODEL_EXTRA) do
	if model_methods[name] then
		tool_methods[name] = model_methods[name]
	end
end
add(methods, "Tool", tool_methods)

function L.prompt_shown(prompt, shown)
	local event = shown and "PromptShown" or "PromptHidden"
	local indicator = shown and "IndicatorShown" or "IndicatorHidden"
	local input = Enum.ProximityPromptInputType.Keyboard
	pcall(function()
		if shown then
			prompt[event]:Fire(input)
		else
			prompt[event]:Fire()
		end
		prompt[indicator]:Fire()
	end)
	local service = L.service("ProximityPromptService")
	if service then
		if shown then
			service[event]:Fire(prompt, input)
		else
			service[event]:Fire(prompt)
		end
		service[indicator]:Fire(prompt)
	end
end

add(methods, "Motor6D", methods.Motor)
local world_methods = {}
for k, v in pairs(methods.Workspace or {}) do
	if string.find(k, "CollisionGroup") or k == "ArePartsTouchingOthers" then
		world_methods[k] = v
	end
end
add(methods, "WorldModel", world_methods)
service_methods("CoreGui", {
	GetGuiObjectsAtPosition = function()
		return {}
	end,
})
plain_signals("LayerCollector", { "SelectionChanged" })
plain_signals("DragDetector", { "MouseClick", "RightMouseClick", "MouseHoverEnter", "MouseHoverLeave" })
add(methods, "Player", {
	LoadCharacterWithHumanoidDescription = function(self, description)
		self:LoadCharacter()
		local c = self.Character
		local h = c and c:FindFirstChildOfClass("Humanoid")
		if h and description then
			h:ApplyDescription(description)
		end
	end,
})
service_signals("ContentProvider", { "AssetFetchFailed" })
service_methods("ContentProvider", (function()
	local keys = {}
	local default
	return {
		GetAssetFetchStatusChangedSignal = function()
			return new_signal()
		end,
		ListEncryptedAssets = function()
			local out = {}
			for id in pairs(keys) do
				table.insert(out, id)
			end
			return out
		end,
		RegisterEncryptedAsset = function(_, id, key)
			keys[tostring(id)] = key
		end,
		RegisterSessionEncryptedAsset = function(_, id, key)
			keys[tostring(id)] = key
		end,
		UnregisterEncryptedAsset = function(_, id)
			keys[tostring(id)] = nil
		end,
		RegisterDefaultEncryptionKey = function(_, key)
			default = key
		end,
		RegisterDefaultSessionKey = function(_, key)
			default = key
		end,
		UnregisterDefaultEncryptionKey = function()
			default = nil
		end,
	}
end)())
add(methods, "TextGenerator", {
	GenerateTextAsync = function()
		error("text generation isn't available in playlibre", 2)
	end,
})
for _, class in ipairs({ "PartOperation", "UnionOperation", "NegateOperation", "IntersectOperation" }) do
	add(methods, class, {
		SubstituteGeometry = function(self, source)
			if typeof(source) ~= "Instance" or not source:IsA("BasePart") then
				error("SubstituteGeometry expects a PartOperation", 2)
			end
			L.substitute_geometry(self, source)
		end,
	})
end

------------------------------------------------------------------------------
-- Buying, avatars, groups and friends
------------------------------------------------------------------------------

local function unavailable(name)
	return function()
		error(name .. " isn't available in playlibre", 2)
	end
end

local receipt_handlers = {}

-- The bound handler for a receipt: one asking for its product first.
function L.receipt_handler(kind, product)
	local any
	for _, h in ipairs(receipt_handlers) do
		if h.conn.Connected and h.kind == kind then
			if h.filter == nil then
				any = any or h.fn
			elseif table.find(h.filter, product) then
				return h.fn
			end
		end
	end
	return any
end

service_signals("MarketplaceService", {
	"PromptBulkPurchaseFinished", "PromptRobloxSubscriptionPurchaseFinished",
})
service_methods("MarketplaceService", {
	BindReceiptHandler = function(_, kind, handler, filter)
		if type(handler) ~= "function" then
			error("BindReceiptHandler expects a function", 2)
		end
		local bound = { kind = kind, fn = handler, filter = filter and table.clone(filter) }
		bound.conn = new_signal():Connect(handler)
		local gone = bound.conn.Disconnect
		bound.conn.Disconnect = function(conn)
			local i = table.find(receipt_handlers, bound)
			if i then
				table.remove(receipt_handlers, i)
			end
			gone(conn)
		end
		table.insert(receipt_handlers, bound)
		return bound.conn
	end,
	GetUserSubscriptionDetailsAsync = function()
		return { SubscriptionState = Enum.SubscriptionState.NeverSubscribed }
	end,
	GetRobloxSubscriptionDetailsAsync = function()
		return { IsSubscribed = false }
	end,
	GetUsersPriceLevelsAsync = function(_, ids)
		local out = {}
		for _, id in ipairs(ids) do
			table.insert(out, { UserId = id, PriceLevel = 1000 })
		end
		return out
	end,
	OpenShop = function() end,
	PromptBulkPurchase = function(self, player)
		task.defer(function()
			self.PromptBulkPurchaseFinished:Fire(player, Enum.MarketplaceBulkPurchasePromptStatus.Error, { Items = {} })
		end)
	end,
	PromptCancelSubscription = function() end,
	PromptRobloxSubscriptionPurchase = function() end,
	PromptVIPServerPurchase = function() end,
	PromptRobuxTransferAsync = unavailable("PromptRobuxTransferAsync"),
	RankProductsAsync = function(self, products)
		local out = {}
		for _, p in ipairs(products) do
			table.insert(out, { ProductIdentifier = p, ProductInfo = self:GetProductInfoAsync(p.Id, p.InfoType) })
		end
		return out
	end,
	RecommendTopProductsAsync = function()
		return {}
	end,
})

local ACCESSORY_OF = {
	Hat = "Hat", HairAccessory = "Hair", FaceAccessory = "Face", NeckAccessory = "Neck",
	ShoulderAccessory = "Shoulder", FrontAccessory = "Front", BackAccessory = "Back", WaistAccessory = "Waist",
	TShirtAccessory = "TShirt", ShirtAccessory = "Shirt", PantsAccessory = "Pants", JacketAccessory = "Jacket",
	SweaterAccessory = "Sweater", ShortsAccessory = "Shorts", LeftShoeAccessory = "LeftShoe",
	RightShoeAccessory = "RightShoe", DressSkirtAccessory = "DressSkirt", EyebrowAccessory = "Eyebrow",
	EyelashAccessory = "Eyelash",
}

local function refused(signal)
	return function(self)
		task.defer(function()
			self[signal]:Fire(Enum.AvatarPromptResult.PermissionDenied)
		end)
	end
end

local function nothing()
	return {}
end

local function copy_look(_, description)
	return description:Clone()
end

service_signals("AvatarEditorService", {
	"PromptCreateOutfitCompleted", "PromptDeleteOutfitCompleted", "PromptRenameOutfitCompleted",
	"PromptSetFavoriteCompleted", "PromptUpdateOutfitCompleted",
})
service_methods("AvatarEditorService", {
	CheckApplyDefaultClothing = copy_look,
	ConformToAvatarRules = copy_look,
	GetAccessoryType = function(_, kind)
		return Enum.AccessoryType[ACCESSORY_OF[kind.Name] or "Unknown"]
	end,
	GetAvatarRules = function()
		local function range(low, high)
			return { Min = low, Max = high, Increment = 0.01 }
		end
		return {
			PlayerAvatarTypes = { "R6", "R15" },
			Scales = {
				Height = range(0.9, 1.05), Width = range(0.7, 1), Head = range(0.95, 1),
				Proportion = range(0, 1), BodyType = range(0, 1),
			},
			WearableAssetTypes = {},
			AccessoryRefinementTypes = {},
			MinimumDeltaEBodyColorDifference = 11.4,
			ProportionsAndBodyTypeEnabledForUser = true,
		}
	end,
	GetBatchItemDetails = nothing,
	GetBundlesByAssetIdAsync = P.empty_pages,
	GetFavorite = function()
		return false
	end,
	GetHeadShapesAsync = nothing,
	GetInventory = P.empty_pages,
	GetOutfitDetails = nothing,
	GetOutfits = P.empty_pages,
	GetRecommendedAssets = nothing,
	GetRecommendedBundles = nothing,
	SearchCatalog = P.empty_pages,
	PromptCreateOutfit = refused("PromptCreateOutfitCompleted"),
	PromptDeleteOutfit = refused("PromptDeleteOutfitCompleted"),
	PromptRenameOutfit = refused("PromptRenameOutfitCompleted"),
	PromptSetFavorite = refused("PromptSetFavoriteCompleted"),
	PromptUpdateOutfit = refused("PromptUpdateOutfitCompleted"),
})

service_methods("GroupService", {
	GetRolesInGroupAsync = function(self, user, group)
		local id = type(user) == "number" and user or user.Id
		for _, g in ipairs(self:GetGroupsAsync(id)) do
			if g.Id == group then
				return { { Name = g.Role, Rank = g.Rank } }
			end
		end
		return {}
	end,
	PromptJoinAsync = function(_, group)
		local player = game:GetService("Players").LocalPlayer
		if player and player:IsInGroup(group) then
			return Enum.GroupMembershipStatus.AlreadyMember
		end
		return Enum.GroupMembershipStatus.None
	end,
})

local function friends_in_server(self)
	local out = {}
	for _, p in ipairs(game:GetService("Players"):GetPlayers()) do
		if p ~= self and self:IsFriendsWith(p.UserId) then
			table.insert(out, p)
		end
	end
	return out
end
add(methods, "Player", {
	GetFriendsInServerAsync = friends_in_server,
	GetFriendsInUniverseAsync = function(self)
		local out = {}
		for _, p in ipairs(friends_in_server(self)) do
			table.insert(out, { VisitorId = p.UserId, PlaceId = game.PlaceId, GameId = game.JobId })
		end
		return out
	end,
	GetFriendsWhoPlayedAsync = function(self)
		local out = {}
		for _, p in ipairs(friends_in_server(self)) do
			table.insert(out, p.UserId)
		end
		return out
	end,
})

service_methods("KeyframeSequenceProvider", {
	RegisterActiveKeyframeSequence = function(_, sequence)
		return L.register_sequence(sequence)
	end,
	GetAnimationsAsync = P.empty_pages,
})
service_methods("InsertService", {
	CreateMeshPartAsync = function(_, mesh, collision, render)
		return game:GetService("AssetService"):CreateMeshPartAsync(
			Content.fromUri(mesh),
			{ CollisionFidelity = collision, RenderFidelity = render }
		)
	end,
})

------------------------------------------------------------------------------
-- Body movers, billboards and terrain
------------------------------------------------------------------------------

local function within(v, most)
	return Vector3.new(
		math.clamp(v.X, -most.X, most.X),
		math.clamp(v.Y, -most.Y, most.Y),
		math.clamp(v.Z, -most.Z, most.Z)
	)
end
local function body_velocity_force(self)
	local part = self.Parent
	if not (part and part:IsA("BasePart")) then
		return Vector3.zero
	end
	return within((self.Velocity - part.AssemblyLinearVelocity) * self.P, self.MaxForce)
end
add(methods, "BodyVelocity", { GetLastForce = body_velocity_force, lastForce = body_velocity_force })
local function body_position_force(self)
	local part = self.Parent
	if not (part and part:IsA("BasePart")) then
		return Vector3.zero
	end
	return within((self.Position - part.Position) * self.P - part.AssemblyLinearVelocity * self.D, self.MaxForce)
end
add(methods, "BodyPosition", { GetLastForce = body_position_force, lastForce = body_position_force })
add(P.signals, "BodyPosition", {
	ReachedTarget = function(obj, sig)
		local there = false
		local watch
		watch = game:GetService("RunService").Heartbeat:Connect(function()
			local part = obj.Parent
			if not part then
				if not obj:IsDescendantOf(game) and #sig.handlers == 0 then
					watch:Disconnect()
				end
				return
			end
			local near = part:IsA("BasePart") and (part.Position - obj.Position).Magnitude < 0.5
			if near and not there then
				sig:Fire()
			end
			there = near
		end)
	end,
})

add(getters, "BillboardGui", {
	CurrentDistance = function(self)
		local camera = workspace.CurrentCamera
		local on = self.Adornee or self.Parent
		if not camera or typeof(on) ~= "Instance" then
			return 0
		end
		local at = on:IsA("Attachment") and on.WorldPosition or on:IsA("PVInstance") and on:GetPivot().Position
		return at and (camera.CFrame.Position - at).Magnitude or 0
	end,
})

P.plain_signals("Terrain", { "Touched", "TouchEnded" })
add(methods, "Terrain", {
	CanCollideWith = function(_, part)
		return part.CanCollide
	end,
	GetVelocityAtPosition = function()
		return Vector3.zero
	end,
	GetNoCollisionConstraints = nothing,
	IsGrounded = function()
		return true
	end,
	Resize = function()
		return false
	end,
})
for _, class in ipairs({ "Decal", "Texture" }) do
	add(props, class, { ResampleMode = "ResamplerMode.Default" })
end
add(props, "Terrain", { GrassLength = 0.7 })
add(props, "Atmosphere", { StartDistance = 0 })
add(props, "HandleAdornment", { DoubleSided = false })
add(props, "TextChatCommand", { MatchMode = "TextChatCommandMatchMode.StartsWith" })
add(props, "StarterPlayer", { CreateDefaultPlayerModule = true, EnableDynamicHeads = "LoadDynamicHeads.Default" })
