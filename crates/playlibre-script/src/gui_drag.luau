-- Dragging GUI objects: UIDragDetectors, and the older `Draggable`.
-- The engine tells L.gui_drag where the pointer is as the player presses on
-- an object, moves and lets go. That becomes motion (the drag style), shaped
-- by the game's constraint functions, kept within the Min/Max settings and
-- the BoundingUI, and applied by the response style.
--
-- Motion is kept as `move`, how far the object's centre goes on screen in
-- pixels, and `turned`, how far it turns in degrees. Each space a script can
-- ask for (see `space_of`) turns that into a UDim2 and back.
local L = ...
local P = L.parts
local add, methods, setters, plain_signals = P.add, P.methods, P.setters, P.plain_signals

local fns = {} -- detector key -> { style = its drag style function, constraints = {} }
local drags = {} -- key of the object being dragged -> its drag
local added = 0 -- constraint functions so far
local telling = false -- whether it is a drag that sets DragUDim2 and DragRotation

local function fns_of(det)
	local key = L.key_of(det)
	local f = fns[key]
	if not f then
		f = { constraints = {} }
		fns[key] = f
	end
	return f
end

local function turn(v, degrees)
	if degrees == 0 then
		return v
	end
	local r = math.rad(degrees)
	local c, s = math.cos(r), math.sin(r)
	return Vector2.new(v.X * c - v.Y * s, v.X * s + v.Y * c)
end

local function is_gui(o)
	return typeof(o) == "Instance" and o:IsA("GuiObject")
end

-- The middle of an object as it shows, with what its parents' turning does.
local function centre(o)
	local c = o.AbsolutePosition + o.AbsoluteSize / 2
	local at = o.Parent
	while is_gui(at) do
		if at.Rotation ~= 0 then
			local around = at.AbsolutePosition + at.AbsoluteSize / 2
			c = around + turn(c - around, at.Rotation)
		end
		at = at.Parent
	end
	return c
end

-- The pixels that a Scale of 1 spans in the Position of something in `parent`.
local function area_in(parent)
	local size = parent:IsA("ScrollingFrame") and parent.AbsoluteCanvasSize or parent.AbsoluteSize
	local pad = parent:FindFirstChildOfClass("UIPadding")
	if pad then
		local k = L.ui_scale(parent)
		local function px(u, span)
			return u.Scale * span + u.Offset * k
		end
		size -= Vector2.new(
			px(pad.PaddingLeft, size.X) + px(pad.PaddingRight, size.X),
			px(pad.PaddingTop, size.Y) + px(pad.PaddingBottom, size.Y)
		)
	end
	return size
end

local function to_pixels(u, space)
	return Vector2.new(
		u.X.Scale * space.size.X + u.X.Offset * space.k,
		u.Y.Scale * space.size.Y + u.Y.Offset * space.k
	)
end

local function ratio(a, b)
	return b ~= 0 and a / b or 0
end

local function to_udim2(v, space, scale)
	if scale then
		return UDim2.fromScale(ratio(v.X, space.size.X), ratio(v.Y, space.size.Y))
	end
	return UDim2.fromOffset(ratio(v.X, space.k), ratio(v.Y, space.k))
end

-- What a drag of `obj` starts from.
local function begin(obj, det, at)
	local parent = obj.Parent
	if not parent or not (is_gui(parent) or parent:IsA("LayerCollector")) then
		return nil
	end
	local reference = det and det.ReferenceUIInstance
	local response = det and det.ResponseStyle.Name or "Offset"
	return {
		object = obj,
		detector = det,
		position = obj.Position,
		rotation = obj.Rotation,
		turned_by = is_gui(parent) and parent.AbsoluteRotation or 0,
		centre = centre(obj),
		hit = at,
		reference = is_gui(reference) and reference or nil,
		scale = response == "Scale" or response == "CustomScale",
		custom = response == "CustomOffset" or response == "CustomScale",
		angle = 0,
		move = Vector2.zero,
		turned = 0,
	}
end

-- A space scripts can give and get motion in: `size` and `k`, the pixels
-- in a Scale and an Offset of 1; `rotation`, how it is turned on screen; and
-- `from` and `angle`, where the object started in it. `position` is where it
-- started as its Position says, in the space where that is what counts.
local function space_of(d, name)
	if name == "Reference" and d.reference then
		local r = d.reference
		local rotation = r.AbsoluteRotation
		return {
			size = r.AbsoluteSize,
			k = L.ui_scale(r),
			rotation = rotation,
			from = turn(d.centre - centre(r), -rotation),
			angle = d.turned_by + d.rotation - rotation,
		}
	elseif name == "LayerCollector" then
		local layer = d.object:FindFirstAncestorWhichIsA("LayerCollector")
		if layer then
			local anchor = (d.object.AnchorPoint - Vector2.new(0.5, 0.5)) * d.object.AbsoluteSize
			return {
				size = layer.AbsoluteSize,
				k = L.ui_scale(layer),
				rotation = 0,
				from = d.centre + turn(anchor, d.turned_by) - layer.AbsolutePosition,
				angle = d.turned_by + d.rotation,
			}
		end
	end
	local parent = d.object.Parent
	local space = { size = area_in(parent), k = L.ui_scale(parent), rotation = d.turned_by, angle = d.rotation }
	space.position = d.position
	space.from = to_pixels(d.position, space)
	return space
end

-- The space DragUDim2 and the limits are in: the reference's, from its
-- middle, or else how far this drag went as the object's parent has it.
local function own_space(d)
	local space = space_of(d, d.reference and "Reference" or "Parent")
	if not d.reference then
		space.from, space.angle, space.position = Vector2.zero, 0, nil
	end
	return space
end

-- Motion as a script sees it, in `space`: from where the object started, or
-- (relative) by how much.
local function express(d, space, relative, move, turned)
	local v = turn(move, -space.rotation)
	if relative then
		return to_udim2(v, space, d.scale), turned
	elseif space.position then
		return space.position + to_udim2(v, space, d.scale), space.angle + turned
	end
	return to_udim2(space.from + v, space, d.scale), space.angle + turned
end

-- The motion that such an answer stands for.
local function understand(space, relative, u, rotation)
	local v = to_pixels(u, space)
	if not relative then
		v -= space.from
		rotation = rotation and rotation - space.angle
	end
	return turn(v, space.rotation), rotation
end

-- What a script's function answers, as motion; nil when it says nothing.
local function answered(d, u, rotation, relativity, space)
	if typeof(u) ~= "UDim2" then
		return nil
	end
	local det = d.detector
	relativity = typeof(relativity) == "EnumItem" and relativity or det.DragRelativity
	space = typeof(space) == "EnumItem" and space or det.DragSpace
	return understand(space_of(d, space.Name), relativity.Name == "Relative", u, tonumber(rotation))
end

-- Where turning by `angle` round the reference's middle takes the object.
local function swing(d, angle)
	if not d.reference then
		return Vector2.zero
	end
	local around = centre(d.reference)
	return around + turn(d.centre - around, angle) - d.centre
end

-- The motion the pointer at `at` asks for.
local function propose(d, at)
	local det = d.detector
	local style = det and det.DragStyle.Name or "TranslatePlane"
	if style == "Scriptable" then
		local fn = fns_of(det).style
		if not fn then
			return nil
		end
		local ok, u, rotation, relativity, space = pcall(fn, at)
		if not ok then
			warn(u)
			return nil
		end
		local move, turned = answered(d, u, rotation, relativity, space)
		return move, turned or 0
	elseif style == "Rotate" then
		local around = d.reference and centre(d.reference) or d.centre
		local a, b = d.hit - around, at - around
		if a.Magnitude > 1e-3 and b.Magnitude > 1e-3 then
			local angle = math.deg(math.atan2(a.X * b.Y - a.Y * b.X, a:Dot(b)))
			-- On from the angle so far, so that it can go round many times.
			d.angle += (angle - d.angle + 180) % 360 - 180
		end
		return swing(d, d.angle), d.angle
	elseif style == "TranslateLine" then
		local axis = det.DragAxis
		if axis.Magnitude < 1e-6 then
			return nil
		end
		local turned_by = d.reference and d.reference.AbsoluteRotation or d.turned_by + d.rotation
		d.axis = turn(axis.Unit, turned_by)
		return d.axis * d.axis:Dot(at - d.hit), 0
	end
	return at - d.hit, 0
end

local function constrain(d, move, turned)
	local det = d.detector
	local list = table.clone(fns_of(det).constraints)
	table.sort(list, function(a, b)
		return a.priority < b.priority or a.priority == b.priority and a.order < b.order
	end)
	for _, c in list do
		local relative = det.DragRelativity.Name == "Relative"
		local u, rotation = express(d, space_of(d, det.DragSpace.Name), relative, move, turned)
		local ok, new, new_rotation, relativity, space = pcall(c.fn, u, rotation)
		if ok then
			local new_move, new_turned = answered(d, new, new_rotation, relativity, space)
			move, turned = new_move or move, new_turned or turned
		else
			warn(new)
		end
	end
	return move, turned
end

local function limited(v, lo, hi)
	return hi > lo and math.clamp(v, lo, hi) or v
end

local function limit(d, move, turned)
	local det = d.detector
	local space = own_space(d)
	local rotation = limited(space.angle + turned, det.MinDragAngle, det.MaxDragAngle) - space.angle
	if det.DragStyle.Name == "Rotate" then
		return move, rotation
	end
	local lo, hi = to_pixels(det.MinDragTranslation, space), to_pixels(det.MaxDragTranslation, space)
	local v = space.from + turn(move, -space.rotation)
	v = Vector2.new(limited(v.X, lo.X, hi.X), limited(v.Y, lo.Y, hi.Y))
	return turn(v - space.from, space.rotation), rotation
end

-- Keeps the object (or the point it is held by) within the BoundingUI.
local function bound(d, move, turned)
	local bounds = d.detector.BoundingUI
	if typeof(bounds) ~= "Instance" or not bounds:IsA("GuiBase2d") then
		return move, turned
	end
	local gui = is_gui(bounds)
	local rotation = gui and bounds.AbsoluteRotation or 0
	local middle = gui and centre(bounds) or bounds.AbsolutePosition + bounds.AbsoluteSize / 2
	local half = bounds.AbsoluteSize / 2
	-- Half of the box around the object, as the bounds are turned.
	local function box(by)
		local r = math.rad(d.turned_by + d.rotation + by - rotation)
		local c, s, size = math.abs(math.cos(r)), math.abs(math.sin(r)), d.object.AbsoluteSize / 2
		return Vector2.new(c * size.X + s * size.Y, s * size.X + c * size.Y)
	end
	local function inside(by, turned)
		local at, room = turn(d.centre + by - middle, -rotation), half - box(turned)
		return math.abs(at.X) <= room.X + 0.01 and math.abs(at.Y) <= room.Y + 0.01
	end
	local how = d.detector.BoundingBehavior.Name
	if how == "Automatic" then
		d.whole = d.whole or inside(d.move, d.turned)
	end
	local at, room = d.centre + move, half
	if how == "EntireObject" or d.whole then
		room -= box(turned)
	else
		at += turn(d.hit - d.centre, turned)
	end
	at = turn(at - middle, -rotation)
	-- (What is wider than the bounds is free to go that way.)
	local function back(v, room)
		return room >= 0 and math.clamp(v, -room, room) - v or 0
	end
	local fix = Vector2.new(back(at.X, room.X), back(at.Y, room.Y))
	if fix.Magnitude < 1e-3 then
		return move, turned
	end
	local style = d.detector.DragStyle.Name
	if style == "Rotate" then
		return d.move, d.turned
	elseif style == "TranslateLine" and d.axis then
		-- Back along the line, as far as the side furthest out needs.
		local axis = turn(d.axis, -rotation)
		local x = math.abs(axis.X) > 1e-3 and fix.X / axis.X or 0
		local y = math.abs(axis.Y) > 1e-3 and fix.Y / axis.Y or 0
		return move + d.axis * (math.abs(x) > math.abs(y) and x or y), turned
	end
	return move + turn(fix, rotation), turned
end

local function place(d, move, turned)
	local space = space_of(d, "Parent")
	d.object.Position = d.position + to_udim2(turn(move, -space.rotation), space, d.scale)
	if turned ~= d.turned then
		d.object.Rotation = d.rotation + turned
	end
end

-- Moves the object, and says how far in DragUDim2 and DragRotation.
local function apply(d, move, turned)
	if not d.custom then
		place(d, move, turned)
	end
	d.move, d.turned = move, turned
	if d.detector then
		local u, rotation = express(d, own_space(d), false, move, turned)
		local det = d.detector
		telling = true
		pcall(function()
			if det.DragUDim2 ~= u then
				det.DragUDim2 = u
			end
			if det.DragRotation ~= rotation then
				det.DragRotation = rotation
			end
		end)
		telling = false
	end
end

local function drag_to(d, at)
	local move, turned = propose(d, at)
	if not move then
		return
	end
	if d.detector then
		local swung = d.detector.DragStyle.Name == "Rotate"
		local proposed, angle = move, turned
		move, turned = constrain(d, move, turned)
		move, turned = limit(d, move, turned)
		if swung and turned ~= angle and (move - proposed).Magnitude < 1e-2 then
			-- Turned less than the pointer asked: it goes round less too.
			move = swing(d, turned)
		end
		move, turned = bound(d, move, turned)
	end
	apply(d, move, turned)
end

local function detector_of(obj)
	for _, child in obj:GetChildren() do
		if child:IsA("UIDragDetector") and child.Enabled then
			return child
		end
	end
	return nil
end

-- One step of a drag: phase "start", "move" or "end". `moves` is false in
-- script VMs other than the main one, which only hear the events.
function L.gui_drag(obj, phase, x, y, moves)
	local key = L.key_of(obj)
	local at = Vector2.new(x, y)
	if phase == "start" then
		local det = detector_of(obj)
		local d = begin(obj, det, at)
		drags[key] = d
		if not d then
			return
		end
		if det then
			if moves then
				apply(d, Vector2.zero, 0)
			end
			det.DragStart:Fire(at)
		else
			obj.DragBegin:Fire(d.position)
		end
		return
	end
	local d = drags[key]
	if not d then
		return
	end
	local det = d.detector
	local gone = not obj.Parent or (det and (det.Parent ~= obj or not det.Enabled))
	if phase == "move" and not gone then
		if moves then
			drag_to(d, at)
		end
		if det then
			det.DragContinue:Fire(at)
		end
		return
	end
	drags[key] = nil
	if det then
		det.DragEnd:Fire(at)
	else
		obj.DragStopped:Fire(x, y)
	end
end

plain_signals("GuiObject", { "DragBegin", "DragStopped" })
plain_signals("UIDragDetector", { "DragStart", "DragContinue", "DragEnd" })

-- A script that sets DragUDim2 or DragRotation while nothing is dragged
-- moves the object by as much.
local function set_by_hand(det, change)
	local obj = det.Parent
	if telling or not is_gui(obj) or drags[L.key_of(obj)] then
		return
	end
	local d = begin(obj, det, Vector2.zero)
	if d and not d.custom then
		local move, turned = change(d, own_space(d))
		place(d, move, turned)
	end
end
add(setters, "UIDragDetector", {
	DragUDim2 = function(self, v, s)
		local was = s.values.DragUDim2 or UDim2.new()
		s.values.DragUDim2 = v
		set_by_hand(self, function(d, space)
			if d.reference then
				return understand(space, false, v), 0
			end
			return understand(space, true, v - was), 0
		end)
	end,
	DragRotation = function(self, v, s)
		local was = s.values.DragRotation or 0
		s.values.DragRotation = v
		set_by_hand(self, function(d, space)
			return Vector2.zero, d.reference and v - space.angle or v - was
		end)
	end,
})

local function reference_of(det)
	local reference, obj = det.ReferenceUIInstance, det.Parent
	if is_gui(reference) then
		return reference
	end
	return is_gui(obj) and is_gui(obj.Parent) and obj.Parent or obj
end
add(methods, "UIDragDetector", {
	SetDragStyleFunction = function(self, fn)
		fns_of(self).style = fn
	end,
	AddConstraintFunction = function(self, priority, fn)
		local list = fns_of(self).constraints
		added += 1
		local entry = { priority = tonumber(priority) or 0, fn = fn, order = added }
		table.insert(list, entry)
		local connection = { Connected = true }
		function connection.Disconnect()
			connection.Connected = false
			local i = table.find(list, entry)
			if i then
				table.remove(list, i)
			end
		end
		connection.disconnect = connection.Disconnect
		return connection
	end,
	GetReferencePosition = function(self)
		local r = reference_of(self)
		return is_gui(r) and r.Position or UDim2.new()
	end,
	GetReferenceRotation = function(self)
		local r = reference_of(self)
		return is_gui(r) and r.Rotation or 0
	end,
})

return nil
