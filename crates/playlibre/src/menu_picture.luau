-- The menu `menu_picture` draws. Members a build doesn't know are skipped, so
-- that the same menu can be drawn by an older one.
local screens = Instance.new("Folder")
screens.Name = "Screens"
screens.Parent = workspace
local screen = Instance.new("ScreenGui")
screen.IgnoreGuiInset = true
screen.Parent = screens

local function make(class, parent, members)
	local thing = Instance.new(class)
	for key, value in members do
		pcall(function()
			thing[key] = value
		end)
	end
	thing.Parent = parent
	return thing
end
-- (CornerRadius rounds all four, so it goes first.)
local function corner(parent, radius, own)
	local all = make("UICorner", nil, { CornerRadius = UDim.new(0, radius) })
	for key, value in own do
		pcall(function()
			all[key] = value
		end)
	end
	all.Parent = parent
end
local function colours(...)
	local list = { ... }
	local points = {}
	for i, colour in list do
		points[i] = ColorSequenceKeypoint.new((i - 1) / (#list - 1), colour)
	end
	return ColorSequence.new(points)
end
local function scale(name)
	local ok, item = pcall(function()
		return Enum.ScaleType[name]
	end)
	return ok and item or Enum.ScaleType.Stretch
end
local rainbow = colours(
	Color3.fromRGB(255, 80, 80),
	Color3.fromRGB(255, 220, 60),
	Color3.fromRGB(80, 230, 120),
	Color3.fromRGB(90, 160, 255)
)
local gold = colours(Color3.fromRGB(255, 240, 150), Color3.fromRGB(255, 150, 30), Color3.fromRGB(255, 240, 150))

-- A wide panel from a small picture, over a tiled floor.
make("ImageLabel", screen, {
	Size = UDim2.fromScale(1, 1), Image = "tile.png", ScaleType = scale("Tile"),
	TileSize = UDim2.fromOffset(48, 48), BorderSizePixel = 0,
})
local panel = make("ImageLabel", screen, {
	Position = UDim2.fromOffset(60, 40), Size = UDim2.fromOffset(780, 480), BackgroundTransparency = 1,
	Image = "panel.png", ScaleType = scale("Slice"), SliceCenter = Rect.new(12, 12, 36, 36), SliceScale = 2,
})
local title = make("TextLabel", panel, {
	Position = UDim2.fromOffset(40, 30), Size = UDim2.fromOffset(700, 90), BackgroundTransparency = 1,
	Text = "RAINBOW RUN", TextSize = 84, TextColor3 = Color3.new(1, 1, 1),
})
make("UIGradient", title, { Color = rainbow })

-- A picture button: small pixels, hard edges.
local face = make("ImageLabel", panel, {
	Position = UDim2.fromOffset(50, 160), Size = UDim2.fromOffset(180, 180), BorderSizePixel = 0,
	Image = "face.png", ResampleMode = Enum.ResamplerMode.Pixelated,
})
corner(face, 30, { TopRightRadius = UDim.new(), BottomLeftRadius = UDim.new() })

-- Buttons with a stroke that runs through colours, and tabs round on top only.
for i, text in { "PLAY", "SHOP" } do
	local button = make("TextButton", panel, {
		Position = UDim2.fromOffset(270, 70 + i * 100), Size = UDim2.fromOffset(300, 76), BorderSizePixel = 0,
		BackgroundColor3 = Color3.new(1, 1, 1), Text = text, TextSize = 40, TextColor3 = Color3.fromRGB(40, 30, 20),
	})
	make("UIGradient", button, { Color = i == 1 and gold or rainbow, Rotation = i == 1 and 90 or 0 })
	corner(button, 20, {})
	local stroke = make("UIStroke", button, {
		Thickness = 4, Color = Color3.new(1, 1, 1), ApplyStrokeMode = Enum.ApplyStrokeMode.Border,
		BorderOffset = UDim.new(0, 5),
	})
	make("UIGradient", stroke, { Color = i == 1 and rainbow or gold })
end
for i, text in { "One", "Two", "Three" } do
	local tab = make("TextLabel", panel, {
		Position = UDim2.fromOffset(-70 + i * 120, 390), Size = UDim2.fromOffset(110, 60), BorderSizePixel = 0,
		BackgroundColor3 = Color3.fromRGB(90, 110, 170), Text = text, TextSize = 24, TextColor3 = Color3.new(1, 1, 1),
	})
	corner(tab, 18, { BottomLeftRadius = UDim.new(), BottomRightRadius = UDim.new() })
end
-- Tiles cut to a round box.
local badge = make("ImageLabel", panel, {
	Position = UDim2.fromOffset(600, 180), Size = UDim2.fromOffset(130, 260), BackgroundTransparency = 1,
	Image = "tile.png", ScaleType = scale("Tile"), TileSize = UDim2.fromOffset(40, 40),
	ImageColor3 = Color3.fromRGB(255, 240, 200),
})
corner(badge, 60, {})
