# Changelog

What changed in each release. The full list of commits for each one is on
its [GitHub release](https://github.com/llamasjc/playlibre/releases) page.

## Unreleased

- **Languages:** German, Italian, Japanese, Korean, Russian, Turkish, Polish
  and Indonesian.
- **Private servers:** invite anyone with a link. The owner copies the
  invite link from the game's page, turns it off or makes a new one,
  removes invited players, and chooses whether friends can join too.

## 0.1.139 (2027-01-02)

- **Play in browser:** holds 60fps by timing the graphics card, lowering
  resolution in small steps. Cheaper shadows, sky and water, lighter FXAA
  instead of MSAA, compressed textures, and far parts fade between detail
  levels.
- **Frame rate:** merged blocks hide sides covered by their neighbours, and
  hats and eyes fade off far characters in the browser and on phones.

## 0.1.138 (2027-01-01)

- **Play in browser:** no longer stuck at 15fps, runs at the screen's rate,
  and suggests Auto when graphics are set too high.
- **Frame rate:** highlight outlines are cheaper.

## 0.1.137 (2026-12-31)

- **Multiplayer:** the joining world and big step batches are sent as
  bytes, so joins are faster.

## 0.1.136 (2026-12-31)

- **Play in browser:** the player and Hub files are kept between visits,
  game files download in parallel, and shaders for glass, neon and
  see-through parts are built while loading.
- **Hub:** updates wait while people are playing, up to 6 hours, and names
  can be held.
- **Frame rate:** GUI is laid out again only for what changed size, and
  lamps, bloom, sun rays, clouds, humanoids, tweens and shape casts are
  cheaper.

## 0.1.135 (2026-12-30)

- **Phones and browser:** less memory, cooler running, cheaper shadows,
  beams, trails and sound, and ETC2 textures in phone browsers.
- **Multiplayer:** moves are sent as changes, so they take less data.
- **Game scripts:** faster event reads, `Connect`, `Wait` and value sets.

## 0.1.134 (2026-12-30)

- **Phones:** games get the phone layout with touch controls from the
  start, the touch stick keeps to its corner, and PlayLibre can turn
  upright on phones and iPads.
- **Memory:** unused pictures, models and sounds are let go, more so when a
  phone runs low.
- **Computers:** every pixel is drawn and edges are smoothed at every level.
- **Frame rate:** cheaper characters, terrain, glow, text layout, host steps
  and script garbage collection.

## 0.1.133 (2026-12-30)

- **Hub:** backups, old game versions and uploads are compressed.

## 0.1.132 (2026-12-30)

- **Play in browser:** frames are timed by when they reach the screen.

## 0.1.131 (2026-12-30)

- **Play in browser:** starts faster, decodes sounds and compiles scripts on
  workers, and lighting, particles and far detail are cheaper.
- **Game scripts:** a local script's `Anchored` stays on its own screen when
  one computer is also the server.

## 0.1.130 (2026-12-29)

- **Frame rate:** scripts and physics reuse more between frames.
- **Fixes:** the server and browser builds work again.

## 0.1.129 (2026-12-29)

- **Frame rate:** the game's GUI is drawn in fewer batches.

## 0.1.128 (2026-12-29)

- **Loading:** phones use every core to prepare pictures, and Actors are
  set up while a join waits on the host.

## 0.1.127 (2026-12-29)

- **Phones:** fewer lights, voices and particles, smaller meshes, pictures
  streamed by screen size, and moves sent as binary.
- **Physics:** resting piles stay asleep unless what they rest on changes.
- **Android:** draw data stays on the processor on older Adreno chips.

## 0.1.126 (2026-12-29)

- **Android:** quality steps down as the phone gets hot, pipelines are
  built off the render thread, and draw lists use more cores.
- **Game scripts:** `Random.new`, `Parent` and property reads are faster.
- **Fixes:** a crash at start.

## 0.1.125 (2026-12-29)

- **Phones:** shorter shadows, cheaper upscaling and sky, and depth kept in
  tile memory.

## 0.1.124 (2026-12-29)

- **Phones:** far and unseen characters, animations and particles update
  less often.

## 0.1.123 (2026-12-29)

- **Phones:** ASTC textures, frames locked to the screen's refresh, and the
  3D view sharpens over a few frames.

## 0.1.122 (2026-12-29)

- **Frame rate:** far anchored parts are drawn as one rough mesh per area,
  and wedges hide what is behind them.
- **Phones:** cheaper lighting and a shorter view distance.

## 0.1.121 (2026-12-29)

- **Android:** draws with Vulkan whenever the phone supports it, and long
  Actor jobs use every core.

## 0.1.120 (2026-12-29)

- **Play in browser:** faster WebGL frames.

## 0.1.119 (2026-12-29)

- **Play in browser:** resolution follows frame time, frames are paced at
  60, and the faster web player is picked.
- **Android:** stays on Vulkan when the phone has a driver.
- **Game scripts:** anchored parts moved by local scripts keep the server's
  position.

## 0.1.118 (2026-12-29)

- **Phones:** the 3D view scales with frame time, steps down when warm, and
  slow phones run at 30fps. Shaders and packed pictures are kept on disk,
  and the picture budget follows the phone's memory.
- **Trackpads:** pinch to zoom and two-finger swipe to turn the camera.
- **Play in browser:** pauses when the mouse is let go, and joins while
  pipelines are still building.
- **Data stores:** saves finish when players leave or the server closes.
- **Fixes:** the app restarts when the graphics card is lost.

## 0.1.117 (2026-12-29)

- **Physics:** characters meet cylinders as their real round shape.
- **Pathfinding:** paths steer around other characters.
- **Android:** highlights no longer crash Adreno phones, and heavy games
  step on their own thread.
- **Phones:** sun rays and depth of field are off below level 8.
- **Mouse:** the pointer shows while turning with the right button.

## 0.1.116 (2026-12-28)

- **Android:** fixes a crash at start on some phones.

## 0.1.115 (2026-12-28)

- **Android:** MSAA is off.

## 0.1.114 (2026-12-28)

- **Android:** the camera cut-out setting is kept after switching apps.

## 0.1.113 (2026-12-28)

- **Android:** another fix for highlights crashing Adreno phones.

## 0.1.112 (2026-12-28)

- **Android:** another fix for highlights crashing Adreno phones.

## 0.1.111 (2026-12-28)

- **Android:** works around an Adreno shader compiler crash with
  highlights.

## 0.1.110 (2026-12-28)

- **Android:** falls back to OpenGL ES after a Vulkan crash.
- **Crash reports** name the pipeline being built and the release version.

## 0.1.109 (2026-12-27)

- **VSync** stays off on computers until it is turned on.
- **Mouse:** the cursor stays still while the right button turns the
  camera.

## 0.1.108 (2026-12-27)

- **Android:** the shader cache is saved on the render thread.

## 0.1.107 (2026-12-27)

- **Android:** the game draws under the camera cut-out in landscape.

## 0.1.106 (2026-12-27)

- **Crash reports** unwind the whole crashed thread.

## 0.1.105 (2026-12-27)

- **Android:** pipelines are never built on background threads.
- **Crash reports** include the version.

## 0.1.104 (2026-12-27)

- **Phones:** the game menu keeps off the screen's edges.

## 0.1.103 (2026-12-27)

- **Android:** pipelines are built one at a time on Adreno.

## 0.1.102 (2026-12-27)

- **Play in browser:** lights no longer blink in busy scenes.

## 0.1.101 (2026-12-27)

- **Android:** fixes a crash after changing graphics settings.

## 0.1.100 (2026-12-26)

- **Movement** uses each frame's own time, so it is smoother.
- **Avatar pictures** show heads and faces.
- **Fixes:** parts server scripts put in the camera are no longer drawn.

## 0.1.99 (2026-12-26)

- **Mouse:** right button camera turning keeps going once the cursor locks.

## 0.1.98 (2026-12-26)

- **Android:** pipelines are built on the render thread with OpenGL ES.

## 0.1.97 (2026-12-26)

- **Crash reports** read the registers on Android.

## 0.1.96 (2026-12-26)

- **Crash reports** include the fault address and a backtrace.

## 0.1.95 (2026-12-26)

- **Accounts:** one account can play from two devices.

## 0.1.94 (2026-12-26)

- **Settings:** a volume slider.
- **Mouse:** the right button turns the camera, and the wheel works in the
  browser.
- **Accounts:** two-step setup shows a QR code and clear steps.
- **Loading:** the loading screen and world no longer flicker when a game
  starts, and 4:3 screens fit.
- **Fixes:** top crashes from the stats page.

## 0.1.93 (2026-12-25)

- **Vehicles** and loose parts move on the player's own computer, and
  joined players ride moving platforms and conveyors.
- **Sound** is mixed in the engine, so changing a playing sound doesn't
  restart it, and joined players hear sound groups.
- **Game scripts:** GUI grids, tables, flex rows, automatic sizes and text
  match the docs, and new objects start with their documented values.
- **Servers** no longer pile up effects, sounds and dead characters.
- **Private servers** show only to players who may join them.
- **Friends** see the game someone plays in the browser.
- **Look:** brushed Metal, and the sun leans by latitude.

## 0.1.92 (2026-12-25)

- **Game scripts:** UIDragDetectors and `Draggable` drag GUI objects, and
  mouse and touch positions line up with GUI positions.
- **Game scripts:** `Activated`, `MouseEnter` and `MouseLeave` pass their
  arguments, `Stats` counts instances and frame time, and `ConfigService`
  exists.
- **Auto graphics** gets the next level's shaders ready before switching,
  and lowers resolution in the browser.
- **Fixes:** raised arms on standing players.

## 0.1.91 (2026-12-24)

- **Android:** the app installs over older copies again.

## 0.1.90 (2026-12-24)

- **Multiplayer:** players own their character, walking is steadier, and
  the character stays put after reconnecting.
- **Camera** eases between steps at low frame rates.

## 0.1.89 (2026-12-24)

- **Friends:** see friends' games and join them from their page.
- **Big maps:** far parts and unused models are let go, and the texture
  budget follows the graphics card.
- **Input lag** is lower with VSync.
- **Pathfinding** is straighter and faster.
- **Loading:** the loading screen stays up until shaders are built.

## 0.1.88 (2026-12-24)

- **Multiplayer:** when the connection drops, the world stays on screen and
  the game reconnects by itself. A card says when the connection is weak,
  with Reconnect and Leave buttons. Big games no longer load forever on
  slow connections, and seats are freed when players leave.
- **Memory:** things a script removes and forgets are freed.
- **Command line:** `playlibre test <game> --players <n>` tests a game with
  a crowd of pretend players over bad networks.
- **Physics** matches the docs on steep slopes, `HipHeight` and bounce.
- **Look:** truer colours, softer shadows, and the old avatar faces are
  back.
- **Website:** typed text is kept and sign out is clean.
- **Fixes:** joined players no longer get doubled GUI, and crashes with huge
  parts and on tiling window managers.

## 0.1.87 (2026-12-24)

- **Frame rate:** drawing keeps going during slow steps on 2-core
  computers.

## 0.1.86 (2026-12-24)

- **Physics:** fixes masses, conveyors, friction, jump heights and touches.
- **Game scripts:** marketplace, avatar editor, friends and body mover
  calls, and plainer error messages.
- **Input:** clicks show a frame sooner and quick key taps are kept.
- **Frame rate:** heavy games step on their own thread, and frames no
  longer pile up on slow graphics cards.

## 0.1.84 (2026-12-24)

- **Input lag:** your own character is sharper and answers sooner.

## 0.1.83 (2026-12-24)

- **Sound:** seeking, looping events, Doppler and reverb.
- **Animation:** easing, weight fades and reverse play.
- **GUI:** sliced and tiled images, font weights and line height.
- **Effects:** particle, beam and trail curves and emitter shapes.
- **Terrain:** smooth and flatten brushes.
- **Look:** light shadows and surface lights.
- **Slow graphics cards** draw fewer pixels with Auto graphics.

## 0.1.82 (2026-12-24)

- **Play in browser:** gets back into the game when graphics reset, and
  retries failed downloads.
- **Avatars:** the plain face is back.

## 0.1.81 (2026-12-24)

- **Avatars:** rounder, with faces.
- **Look:** smoother sky, deeper clouds, rippled water, surface relief and
  sharper textures.
- **Fixes:** joins stuck loading on slow connections, the browser player
  hanging at the start, and crashes from broken meshes and deep `Clone`.

## 0.1.80 (2026-12-24)

- **Editor:** fixes lost work, undo, shortcuts and moving models.
- **Fixes:** a browser crash with highlights and an Android freeze.

## 0.1.79 (2026-12-23)

- **Frame rate:** big gains across lights, shadows, terrain, physics,
  scripts, particles and crowds. Frames are drawn between game steps, and
  heavy games step on their own thread.
- **Look:** material textures are laid by the stud on every side.

## 0.1.78 (2026-12-23)

- **Auto graphics** no longer lowers resolution on computers, and close
  clothes and decals load at full size.

## 0.1.77 (2026-12-23)

- **Fixes:** blank games on Windows, and messages to new Actors.

## 0.1.76 (2026-12-23)

- **Frame rate:** bloom is drawn in the tone mapping pass and more is kept
  between frames.

## 0.1.75 (2026-12-23)

- **Fixes:** the browser player closing at the start.

## 0.1.74 (2026-12-23)

- **Frame rate:** cheaper sun, sky, water, beams, name labels and crowds,
  and pictures load off the main thread.

## 0.1.73 (2026-12-23)

- **Game scripts:** PreSimulation-style events, and searching the whole map
  is cheaper.

## 0.1.72 (2026-12-23)

- **Fixes:** the browser and 32-bit Android builds.

## 0.1.71 (2026-12-23)

- **Frame rate:** less work finding what is in view.

## 0.1.69 (2026-12-23)

- **Frame rate:** faster scripts, raycasts, moving parts and garbage
  collection, and drawing runs on its own thread.
- **Auto graphics** follows VSync and starts low on weak cards.

## 0.1.68 (2026-12-22)

- **Frame rate:** replays record with less work.

## 0.1.67 (2026-12-22)

- **Command line:** `playlibre bench` measures a game's frame rate.
- **Frame rate:** cheaper drawing and hidden part checks.

## 0.1.66 (2026-12-22)

- **Frame rate:** cheaper physics, corner shading, billboards and 3D icons.

## 0.1.65 (2026-12-22)

- **Frame rate:** GUI layout is kept when parts change elsewhere.

## 0.1.64 (2026-12-22)

- **Fixes:** build fixes.

## 0.1.63 (2026-12-21)

- **VSync** setting, and frame stats split work from waiting.
- **Frame rate:** cheaper highlights and occlusion culling.

## 0.1.62 (2026-12-21)

- **Frame rate:** faster raycast and overlap filters.

## 0.1.61 (2026-12-21)

- **Frame rate:** automatic graphics aims at 200fps on computers, physics
  and script calls are faster, events for added parts fire faster, and
  bloom is cheaper and off when nothing glows.
- **Play in browser:** no longer crashes in the factory game, and the
  whole player is built for speed.
- **Fixes:** no more white flashes in the intro.

## 0.1.60 (2026-12-21)

- **Lighting:** brighter colours and cheaper shadows.
- **Jumping:** steep walls no longer count as ground, so holding jump
  doesn't fly.
- **Mouse** position is kept when the pointer leaves the view.

## 0.1.59 (2026-12-21)

- **Places:** publish to and open any of a game's places from the editor.
- **Create:** website links open in the app that's already running, and
  download errors show on Home.
- **Frame rate:** the game's server runs on its own thread when playing
  from Home.
- **Characters** no longer spin when looking straight up or down.
- **Camera:** pressing V no longer breaks it.
- **Highlights** are a flat fill with a thin outline.
- **GUI:** turned frames turn what's in them.
- **See-through parts** draw over textures and decals, so blueprints show.
- **Chests and buildings** open, as ReplicatedFirst scripts run first.
- **PlayerGui** folders stay on respawn, so drill bars and accumulator
  charge show.

## 0.1.58 (2026-12-20)

- **Frame rate on computers:** no longer capped at the screen's rate, and
  auto quality turns off shadows before lowering resolution.
- **Shadows** reach further, on computers and in the browser.
- **Textures:** pictures drawn with TextureContent show, so the factory
  floor has its texture again.

## 0.1.57 (2026-12-19)

- **Updates** install before anything else when the app opens.
- **Community servers:** the server ships for Windows, macOS and ARM, hosts
  must be linked with current Terms, and server time stays in step on slow
  computers.
- **Terms:** new accounts agree to them, and chat off is respected in
  comments and group posts.
- **Website:** your own games open in the editor in PlayLibre.
- **Play in browser:** faster engine build, sky light from above, sharper
  fading sun shadows and steadier textures.
- **Game menus:** a dark mode setting, and the blue loading screen is back.
- **Tools** welded into a hand swing with it when joined.
- **Frame rate on computers:** mailbox present mode capped at the screen's
  rate, and auto quality no longer turns on TAA when it lowers resolution.

## 0.1.56 (2026-12-19)

- **Fixes:** the Hub server and dedicated servers build again.

## 0.1.55 (2026-12-19)

- **Emoji** are drawn in colour.
- **Avatars:** the smooth body option is gone.
- **Look:** steadier lighting and terrain, and frame stats with Shift+F1 in
  the browser player.
- **Speed:** resting parts sleep, and `GetTagged` and method calls are
  faster.
- **Fixes:** characters no longer jump when the host catches up, local
  scripts can walk a joined player with `MoveTo`, walking speed holds at low
  frame rates, and the window follows its real size when a resize is
  refused.

- **Your data:** download everything the Hub keeps about you, or close
  your account, from your profile or the app.
- **Copyright:** a form for copyright notices and counter notices; three
  notices upheld ban the account.
- **Cash outs** need tax details first.
- **Picture checks:** uploads are checked with PhotoDNA when the Hub has a key.
- **Hub servers:** offsite backups with rclone and uptime pings.
- **Status page** on the website.
- **Owners** need two-step sign-in to moderate.
- **Sign-in emails** when an account signs in from a new address.
- **Sales tax:** Stripe Tax and Terms consent at checkout, when turned on.
- **iOS privacy manifest**, `security.txt`, and checked backups.
- **Security emails** when a password, email or two-step sign-in changes,
  or an account is closed.
- **Terms:** who runs PlayLibre, governing law, reporting illegal content
  without an account, and closing accounts.
- **Play in browser:** drawn with WebGPU where the browser has it, and
  WebGL 2 everywhere else.
- **Dedicated servers:** the Hub's game servers are the app built without
  graphics (`cargo build -p playlibre --no-default-features`). It builds
  much faster and needs no graphics or sound libraries.
- **Reserved servers:** codes from `ReserveServer` are reserved on the Hub
  by the game's own server, and only those codes start a server.
- **Regions:** the Hub runs game servers on computers in other regions,
  and Play picks the closest one by ping.
- **Texture streaming:** pictures on parts load small first, sharpen as
  you get closer and shrink again far away, within a memory budget.
- **Upscaling:** when the 3D view draws fewer pixels than the screen, on
  phones, the web and the lowest levels, it is smoothed over frames (TAA)
  and sharpened before it is stretched to fit.
- **Accessibility:** colour blind filters, sound captions and UI scale, in
  the top bar and the pause menu's Settings.
- **Smaller moves over the network:** moving parts go as binary snapshots,
  sent as changes from what the other computer has received.
- **Fixes:** parts moving on conveyor belts no longer keep every resting
  part awake, render step bindings run after RenderStepped, a mouse button
  let go over a GUI is released, and lights fade in and out as they come
  and go instead of popping.
- **Leaving games:** closing the app or leaving a joined game tells the
  host at once, so the player leaves right away instead of standing in the
  game. Players whose connection goes silent are let go after 10 seconds
  (was 20), even when they vanish halfway through sending something.

## 0.1.39 (2026-12-06)

- **Servers:** scripts, Hub connections and player moves are hardened.
- **Phones:** taps reach GUI buttons as touches, shaders compile in the
  background, touches are only looked for where something listens, and
  admins can turn on frame stats from the pause menu.
- **Physics:** resting piles fall asleep and property lookups are faster.
- **Play in browser:** the browser player is brought up to the app.
- **Fixes:** the follow camera turns while scripts move it, script-made mesh
  spheres are round, anchored parts moved by the server no longer float, and
  client terrain stays out of server raycasts in solo play.

## 0.1.38 (2026-12-05)

- **Phones:** parallel scripts run on the fast cores, Android gets
  performance hints, and phone controls, pause menu buttons and highlight
  lag are fixed.
- **Physics:** loose parts are simulated by the nearest player's computer.
- **Avatars:** jump, fall, climb, swim and idle moves play from an Animate
  script, and tracks blend by priority and weight.
- **Servers:** the host checks more of what guests send.
- **Play in browser:** web players connect once the renderer is running.
- **Graphics:** automatic quality changes more slowly, and billboards get
  their drawn size.

## 0.1.37 (2026-12-04)

- **Faster:** places load faster and send less over the network, the
  frame loop reuses its buffers, scripts compile to native code over the
  first frames, parallel script threads are kept between frames, and
  recent CSG shapes are remembered.
- **Graphics:** parts and terrain no longer flicker while walking, and the
  view reaches as far as the graphics level allows, also when joined.
- **Scripts:** the audio API (players, wires, emitters, listeners and
  effects), UI styles, groups and friends, more API methods, events,
  curves, Path2D and collections, EditableMesh drawing and UIPageLayout
  page slides.
- **Properties:** MaxSlopeAngle, FloorMaterial, tool Grip,
  ManualActivationOnly, grid layout order and alignment, stroke modes,
  placeholder colour, scroll bar side and insets, global shadows, water
  colour, particle time scale, emission direction and locking, constraint
  modes, winches and spring limits.
- **Marketplace:** models and plugins can be sold.
- **Play in browser:** guests are named PlayerXXXX.
- **Bullet Hell:** symbol glyphs, touch positions and number/string
  properties are fixed.
- **More API:** missing services, classes, types, enums and library
  functions.
- **Night:** colour corrections stack, a softer tint and no crushed
  shadows, so nights are no longer blue.
- **Faster:** shared particle materials, no depth prepass on WebGL2,
  mimalloc, part CFrame set without going through mlua, modules loaded
  once per Actor, quicker start, join and frames, faster network
  compression, a fast hash for script maps, and inlined maths and property
  reads.
- **Offline:** downloaded games play offline only when the owner allows it.
- **Joined players:** parts welded to your character stay on it.
- **Play:** the game ends when the app closes, and a solo game ends when a
  phone puts the app in the background. No more view hitches from part
  sync and clustering.
- **Builds:** the 32-bit build works again.

## 0.1.36 (2026-12-04)

- **Faster:** script property reads and writes, physics, avatar climb
  checks, particles, lights, trails and sounds, GUI drawing, and the web
  player and phone drawing.
- **Play:** the chat command crash is fixed, worlds stay saved, and the
  game shows when you are offline. Only the owner can save or publish a
  game.
- **Offline:** the game list and icons are kept for offline play.
- **Play in browser:** the page shows why the connection was lost, keeps
  the loading card up until the game starts, and names players like the
  app.
- **Android:** script errors no longer crash the app, links open in the
  browser, the touch stick stays where the thumb went down, the cut-out
  strip is filled, and menus scroll with a fling.
- **Avatars:** joint-held parts no longer fall on joined computers, and the
  body no longer fades while a script runs the camera.
- **Camera:** scripts can turn the follow camera, and orthographic cameras
  work.
- **Graphics:** neon glows under a place's bloom, no more sky flash when
  shaders change, GUI fixes show the same frame, games are told the picked
  graphics level, and unused materials are freed.
- **Terrain:** expanded terrain is read, and water can fill part of a cell.
- **Unions:** shapes come from matching copies, and cut unions are lighter.
- **Scripts:** input actions, and parallel code can read CurrentCamera and
  Terrain.

## 0.1.35 (2026-12-03)

- **Play:** games run in the game view, not inside the editor, and Play
  starts the game for everyone editing together.
- **Play in browser:** the play page loads again.
- **Chat:** voice controls and chat are in one panel.
- **Physics:** round cylinders, higher steps, real unions and special mesh
  settings. Terrain cells are 4 studs.
- **Graphics:** no more flicker, a longer view distance, steadier auto
  graphics, and a darker night sky with brighter stars.
- **Scripts:** lenient script members have real behaviour, handle
  adornments are drawn, and parallel code can read the viewport size and
  server time.
- **Online:** Hub lookups for players, models and items, and sound effects.
- **Catalog:** shirts and pants are no longer sold.
- **Code of conduct:** reports go to conduct@playlibre.net.

## 0.1.34 (2026-12-02)

- **Games:** with display scaling on Windows and Linux (150%, 175% and so
  on), games' GUI is laid out in the screen's real pixels, so HUDs are no
  longer blown up and panels fit the screen.
- **Speed:** each highlight is drawn as one merged piece, so games with
  big highlighted areas (the factory game's domes) draw much faster.
- **Play in browser:** the release builds the browser player reliably.

## 0.1.33 (2026-12-02)

- **Multiplayer:** characters and parts the server moves now glide smoothly
  on players' screens instead of hopping. Each move carries the server's
  time and is drawn a moment later, between the two moves around it, so late
  or lost moves no longer show; a part carries on at most 0.1 s past its
  last move. Parts a script moves only now and then (twice a second, say)
  are drawn a little further behind so they still move smoothly, and a part
  a local script moves is left to that script until the server moves it
  again.
- **Multiplayer:** when a part stops, where it stopped is sent straight
  away, so it no longer overshoots. Busy worlds send their moves compressed
  instead of as dozens of datagrams a frame, which overfilled the
  connection and got other datagrams, such as unreliable events, dropped.
- **Play in browser:** the browser player gets past joining a game, and
  signed-in players are let in.
- **Shop:** hats show whole in pictures, big and detailed hats can be
  worn, and hats no longer fail to save with "the signature does not
  match". The Mini UFO, Star crown, Nerd glasses and other hats with
  broken parts are fixed, and the Mushroom cap leaves the catalog (whoever
  has it keeps it). Hat fixes reach the live shop and everyone wearing
  them.
- **Characters:** `CharacterAppearanceLoaded` fires and
  `HasAppearanceLoaded` waits for the player's look, so games that copy
  the character get its hat and colours. Eyes and hats stay on characters
  made bigger with `ScaleTo`.
- **Unions:** published unions take their real shapes from their saved
  assets instead of showing as blocks, and `playlibre shapes <place>` lists
  or fetches the missing ones.

## 0.1.32 (2026-12-01)

- **Chat commands:** lines typed in the chat box reach the game's scripts:
  `Player.Chatted` fires (slash commands included) and `TextChatCommand`s
  run, so admin commands such as `/load` work. The chat box also opens in
  solo play.
- **Play in browser:** the button on a game's page opens the browser
  player, and websites set up by an older updater now get the player too.
- **Releases:** pushing a new version to `main` publishes it, with no tag
  to push by hand.

## 0.1.31 (2026-12-01)

- **Scripts:** scripts under an Actor run on several cores at once.
  `task.desynchronize`, `ConnectParallel`, `Actor:SendMessage` and
  `SharedTable` work as the public API docs describe.
- **Games:** 3D models load in the background, so zooming in on a busy
  game no longer freezes it. A GUI object's UI scales all count, so panels
  that shrink to fit side by side do. Moves sent as datagrams are read and
  written faster.
- **Speed:** on computers the 3D view skips drawing what is hidden behind
  nearer things, so machines behind walls cost nothing to draw.
- **Input:** the middle mouse button, the mouse wheel and mouse movement
  reach scripts (`MouseButton3`, `MouseWheel`, `MouseMovement`,
  `GetMouseDelta`, `InputChanged` and the mouse's button and wheel events).
- **Materials:** `SurfaceAppearance` and `MaterialVariant` draw their
  colour, normal, metalness and roughness pictures, and `MaterialService`
  is a real service with `GetMaterialVariant` and base material overrides.
- **App:** in tall windows a game's page, server rows, the marketplace and
  the editor fit the width instead of running off the edge.
- Players need 0.1.31 to join servers running 0.1.31.

## 0.1.30 (2026-12-01)

- **Play in the browser:** a game's page on the website has "Play in
  browser", which runs the game in the browser with no install. Guests can
  play but not chat.
- **Night:** a real night sky with a moon, stars and cool moonlight from
  above. Shadows keep their colour instead of turning black, and dusk glows
  orange on the sun's side.
- **Games:** server-timed animations play on time on every player's
  computer, head meshes are drawn head-sized, and tools welded into a
  player's hand stay there. Dragged items drop into chests, and lists sized
  to fit what they hold measure all of it, so unlock banners show whole.
  The whole view no longer flashes darker for a frame each time the time of
  day moves on.
- **Speed:** big games open about twice as fast in the editor (and faster
  again the second time), and the minute-long autosave no longer stalls a
  frame. Games that add and remove things every frame no longer make the
  engine walk the whole world each frame, and GUI sizes are kept until
  something changes.

## 0.1.29 (2026-11-30)

- **Multiplayer:** moves and `UnreliableRemoteEvent` travel as datagrams
  beside the game connection, so one lost packet no longer holds up all the
  movement behind it. Payloads over 1000 bytes are dropped with a warning.
  Where datagrams can't get through, everything goes the old way.
- **Servers:** `MessagingService` and `MemoryStoreService` are shared by all
  of a game's servers through the Hub, so global leaderboards, cross-server
  matchmaking and admin broadcasts work.
- **Invites:** `SocialService:PromptGameInvite` opens a friends list, and an
  invited friend gets a message with a Join button.
- **Sounds:** sounds in parts and attachments fall off with distance and pan
  left and right as the public API docs say.
- **Physics:** physics runs at a fixed rate whatever the frame rate. Parts
  float by weight in water, swimmers can dive, and characters walk smoothly
  up and down terrain slopes.
- **Games:** big maps' terrain is built 23 times faster on every core. The
  camera no longer flickers among machines, and models no longer reload
  each time a file arrives from the Hub.
- **Updates:** the update list expires, so an old one can't be replayed to
  hold back updates.
- **No more Libroxel:** nothing in PlayLibre uses the old name any more.
  - The Android and iOS app is `net.playlibre.app`, a new store listing.
    Players install it fresh; the old `com.libroxel.app` gets no updates.
  - Copies of the app from before the rename can no longer sign in, use the
    Hub or join games: signed messages, download headers and the multiplayer
    protocol (`playlibre/game/1`) all use the new name.
  - `libroxel://` links no longer open the app (the old link registration is
    removed on Windows and Linux), and libroxel.com no longer redirects.
  - Installers, the Debian package and releases drop every old file, command
    and registry key. The Hub no longer reads `LIBROXEL_…` settings, and the
    setup scripts no longer move servers set up under the old names.
  - Games and saved data made before the rename still open: they are
    converted to the new names as they load, and a Hub converts the games,
    places, items and saved badges it keeps once, the first time it starts.

## 0.1.28 (2026-11-28)

- **Shop:** more hats and outfits, and new prices for the shop and Credit
  packs. The Credit Crown is the first limited item, 100 copies at 2,500
  Credits. Only PlayLibre makes limited items.
- **Tall hat:** only the first 100 accounts can wear it. Later accounts
  wearing it go back to no hat.
- **Avatar:** the brick body is gone. Characters fall apart when reset
  while moving.
- **Games:** shadows no longer shimmer while the sun moves, and the kart
  race is faster on slow devices. Fixes for key input lookups, neon glow,
  part reflectance, model pivots, client-side physics and camera follow.
- **App:** the Hub's time comes from `/time`, and the friends list says why
  it failed to load.

## 0.1.27 (2026-11-28)

- **Scripts:** a BillboardGui's `Adornee` and `SizeOffset` place it, an
  attachment's `CFrame` and `WorldCFrame` can be set, and `game.CreatorId`
  says who made the game. Script calls are faster.
- **Games:** joining and world updates are faster, and big places draw
  faster. The mouse is only locked in first person, while turning, or when
  a script asks. Fixes for the bullet hell game's avatar copies, zoomed
  cameras and fall height.
- **App:** text boxes with labels over them can be typed in, and Profile
  shows the version.
- Players need 0.1.27 to join servers running 0.1.27.

## 0.1.26 (2026-11-28)

- **Scripts:** the PlayerModule's controls (`GetControls`, `Enable`,
  `Disable`, `GetMoveVector`) work, and actions bound to `Enum.PlayerActions`
  can hold the character still. `IsWindowFocused`, `SharedTableRegistry`,
  `SetGameplayPausedNotificationEnabled` and the EditableMesh colour and
  normal calls are there too.

## 0.1.25 (2026-11-28)

- **Scripts:** `PlayerGui:GetGuiObjectsAtPosition` and the older
  `PhysicsService` collision group calls work. Local scripts can move their
  own character in joined games, so players no longer fall during cutscenes.
- **Clock:** signing in and other signed requests work when the computer's
  clock is off.
- **Leaving a game** goes back to the editor only when the game was started
  from the editor.
- **Host it myself** is gone.

## 0.1.24 (2026-11-27)

- **Android:** 32-bit phones get the app again; 0.1.23 didn't build for them.

## 0.1.23 (2026-11-27)

- **Limited items:** creators can make a priced item limited, with a stock,
  a number of days on sale, or both. Each copy has a serial number. Owners
  can sell copies on for Credits (30% fee) with a price history, and trade
  them: one player offers, the other accepts or declines, and both confirm
  before the items move.

- **Group games and funds:** a group's owner picks what each member can
  do: edit the group's games, pay from its funds, clear the wall, or manage
  members. Members who can edit a group's games can download, publish,
  and manage them. Sales and play time from group games go to the group's
  funds, which can pay members.

- **Brick body:** a second body to pick on the Avatar page, with a round
  head, hands, feet and hips. Animations, clothes and hats work on it.

- **Developer products:** creators can sell things players buy again and
  again, such as coins, on the Products tab of a game on the Create page.
  `MarketplaceService:PromptProductPurchase` shows the product in the
  player's app, and each purchase goes to `MarketplaceService.ProcessReceipt`
  until it answers `PurchaseGranted`, so a purchase is granted once even if
  the player leaves or the server stops first. Creators get their share as
  with passes.

## 0.1.22 (2026-11-27)

- **No free Credits:** badges no longer give Credits, and a creator's
  share of a sale only counts what the buyer paid for. On the Hub,
  `playlibre-admin credits <name>` shows where an account's Credits came
  from, and `playlibre-admin credits free take` takes back the free ones.

- **Phones:** the home screen has a compact top bar on small screens, with
  Donate and Language in a menu. In games, a menu button and a player list
  button sit at the top left, the player list starts hidden, the pause menu
  has bigger buttons and fits short screens, and buttons and text are
  bigger to tap.

## 0.1.21 (2026-11-26)

- **Loading screen lines:** the turning cubes on the loading screen no
  longer flash thin lines across the screen. When a cube face turned
  almost side-on, the corners of its outline were drawn as long needles;
  faces and their edges are now drawn separately so no corner can stick
  out. The little cubes going round behind the big one are now hidden by
  it instead of showing through.

- **Big games on servers:** a game with more than 5,000 parts no longer
  streams unless it turns `StreamingEnabled` on itself. Before, its
  players only got the parts near them, so scripts that use far parts
  (`workspace.Shop.Counter`) stopped with an error, though the game
  worked in the editor. Every part now comes, as it does there.
- **Faster first join:** a server makes its players' code hard to read
  as it starts, on other threads, instead of while the first player
  joins. In a test game with 300 modules this took the server's longest
  pause from about 1 s to 19 ms. It also remembers that code by size
  rather than by count, so a game with thousands of modules isn't worked
  out again for each player.
- **Saved progress:** games played on the Hub's servers keep their data
  stores on the Hub, so coins, levels and unlocks carry over from one
  server to the next and outlast a server stopping. Servers trade changes
  with the Hub every few seconds and send the last ones when they stop.
  A creator hosting their own game keeps its data there too.
- **Game passes inside games:** `MarketplaceService:PromptGamePassPurchase`
  shows the pass with its price and buys it with the player's Credits,
  `UserOwnsGamePassAsync` answers from the Hub, and `GetProductInfo` with
  `Enum.InfoType.GamePass` gives the pass's name and price.
- **Game icons and screenshots:** creators put up an icon and up to six
  screenshots on their game's Settings page on the website. They show on
  the game's page, in lists and in the app. The Hub draws every picture
  again at a set size before keeping it.
- **Genres and tags:** creators pick their game's genre and up to five
  tags. A game's page links to other games with the same genre or tag,
  and Search finds games by their tags.
- **Following and notifications:** follow a game to hear when it is
  updated, and a creator to hear about their new games. The bell at the
  top of the website lists friend requests, messages, group invites,
  badges, sales and news from what you follow.
- **Games with more than one place:** creators add more places to a game
  (a lobby and its levels, say) on its Settings page. Scripts send
  players between them with `TeleportService` (`Teleport`,
  `TeleportAsync`, `TeleportToPrivateServer`, `TeleportPartyAsync`,
  `ReserveServer`), with teleport data that `Player:GetJoinData()` and
  `GetLocalPlayerTeleportData` give back there. `game.PlaceId`,
  `game.GameId`, `game.JobId`, `game.PrivateServerId` and
  `game.PrivateServerOwnerId` say where a script is. Every place shares
  the game's saved data.
- **Private servers:** make a server of a game for you and your friends
  from its page on the website. Only you and your friends can join it,
  and it isn't on the server list. Reserved servers from `ReserveServer`
  only take the players a script sends there.
- **Saved data follows you:** a player's `UserId` comes from their key, so
  it is the same on every server of a game and their saved data finds
  them.
- **Clothes:** Hat-Makers add shirts (short or long-sleeved) and trousers
  to the catalog from the Avatar page on the website. Players wear them in
  the app and on the website, and characters wearing them have a `Shirt`
  or `Pants` in them.

## 0.1.20 (2026-11-26)

- **Game pages have numbers:** every game has a number, and its page on
  the website is `/games/<number>/<name>` (such as
  `/games/12/my-cool-game`). The number alone opens it, a wrong or old
  name moves to the right address, and old `/game/<id>` links still work.
  Games a Hub already has are numbered when it starts, and a number never
  changes or goes to another game. My games in the app has a Page button
  that opens it.
- **Website:** the site loads again. 0.1.19 stopped before showing any tabs,
  because a part of the page was there twice. The site's update also puts
  its files in place when its folder is a link to the old one.
- **Avatars:** the app shows the look the account has on the Hub, the
  same one the website and other players see. Changes made on the website
  reach a game already being played. Picking a look needs an account.
- **Credits:** there are no more free daily Credits. Your balance shows at
  the top right, by your name, in the app and on the website.
- **Hats:** only Hat-Makers add hats to the catalog. The Hub's owners give
  that out on the website's Moderation page or with
  `playlibre-hub hat-maker add|remove`.

## 0.1.19 (2026-11-26)

- **Hub servers:** the updater sets the Hub up again when its service is
  missing, instead of saying it is already on that version and leaving
  the Hub stopped (which a server moved from Libroxel could hit).
- **Website:** avatar pictures (heads on profiles and friends, whole bodies
  on profiles and the Avatar page) now show. The site's security rules
  only allowed pictures from the site itself, so the browser blocked the
  ones the Hub draws.
- **Android:** menus stay clear of the notch again in release builds.
- **Built-in pictures, sounds and animations are `playlibre://…` now**
  (`playlibre://coin`, `playlibre://wave` and so on) in the editor's help,
  the starter games and the docs. `libroxel://…` names in games made
  before the rename still work the same.
- Script errors no longer name the old `libroxel.` chunks, and the Hub's
  status page says `"hub": "playlibre"`.
- **Moving from Libroxel to PlayLibre without losing anyone:**
  - Macs on a Libroxel version update to PlayLibre by themselves (the update
    archive also holds the app under its old name, which their updater
    looks for).
  - A Hub or website server set up as Libroxel moves itself to the new
    names (settings, data, service account, services and commands) the
    first time the new `setup-hub.sh` or `setup-site.sh` runs. The old
    folders stay as links, and `libroxel-admin` keeps working.
  - The Hub answers on both `hub.playlibre.net` and `hub.libroxel.com`,
    which older copies of the app use, and reads `LIBROXEL_…` settings
    where there is no `PLAYLIBRE_…` one, so email codes keep going out.
  - libroxel.com (and www.libroxel.com) sends every page on to the same
    page on playlibre.net.
- **Games are much harder to steal:**
  - A published game's place, with its server scripts and storage, now
    goes only to its creator and the Hub's own servers, on every Hub.
    Everyone else plays it by joining a server. (Before, on a Hub without
    servers of its own, anyone could download the whole game.)
  - Local scripts and the modules players' computers can see are sent with
    no comments, no indentation and no local names. They run exactly the
    same (checked against the original's bytecode before sending) and
    errors still point at the right line.
  - Game scripts can't read any script's `Source`, so a careless
    RemoteFunction can't hand out the server's code, and a failed
    `InvokeServer` no longer shows the player the server's stack trace.
  - Pictures, meshes and sounds kept from the Hub are sealed on disk with
    this computer's own key, and are checked against their hash when they
    arrive.
  - Joining someone else's game from the editor shows it the way players
    see it: no Explorer, Properties or script editor over their game.

## 0.1.16 (2026-11-24)

- **Android:** the app opens again on 64-bit phones. It quit on launch
  with "cannot locate symbol `__clear_cache`".
- **Steadier multiplayer:**
  - Both sides of a game say something at least once a second, so a
    connection that goes quiet without hanging up (Wi-Fi that drops, a
    computer that sleeps) is noticed after 20 seconds: the host lets that
    player go instead of keeping them standing there for ever with the
    world piling up for them, and the joined computer says the host
    stopped answering instead of freezing.
  - A joined game whose connection drops tries to come back by itself a
    few times (1, 2, 4, 8 and 16 seconds apart, once the host answers),
    and the status bar has a Reconnect button. The player comes back with
    the same name and look and gets the world as it is now.
  - When the host stops the game, everyone still in it is told "The host
    ended the game" (and nothing tries to reconnect).
  - `InvokeServer` no longer waits for ever: it fails when the connection
    is lost, when the RemoteFunction isn't on the server (or is gone from
    it), or when a computer calls too often.
  - Long games no longer keep everything they ever destroyed: bullets,
    effects and old characters are freed every few seconds once no script
    can reach them, on the host and on every joined computer. Fifteen
    seconds of ten bullets a frame used to leave about 90,000 of them in
    memory.
  - Streamed games no longer collect a list of held-back changes that
    only grew while things were being made or destroyed.
  - New tests play games over a pretend network (delay, jitter, lost
    packets, lag spikes, connections that go silent or hang up) with
    many players joining and leaving, and check each joined computer
    ends up with exactly the host's world.

- **Safer for creators and players:**
  - Edit together now needs the share's code or password, and the person
    sharing lets each guest in by name before they see anything. Each
    share uses a key of its own, so its code can't be worked out from
    the sharer's player id.
  - A game can only open picture, sound and model files inside its own
    folders: no full paths elsewhere, no `..`, no network shares (which
    on Windows would hand someone the user's sign-in), only ordinary
    files up to 64 MB. Pictures that claim to be huge are not unpacked.
  - Instances a player's computer names in `FireServer` and
    `InvokeServer` reach the server's scripts only if that computer was
    sent them: nothing from `ServerStorage`.
  - Walking through walls is caught like moving too fast.
  - Players who join by code are known to the host by their key: someone
    removed from a game can't come back under another name. While a game
    has a join code it takes players only through it, and joins by
    address show a safety code on both computers.
  - The Hub lists a server under a game only when its host signs it, and
    the join code must reach the computer that signed.
  - The Hub keeps password salts and keys encrypted with its key file,
    gives the same made-up salt for names with no password (so the
    sign-in page can't tell which names have one), and counts wrong
    passwords per name and address, so a stranger can't lock someone out.
  - `HttpService:GenerateGUID` uses the system's secure random numbers.
  - A joined computer's scripts may use 512 MB of memory, and a phone's 768 MB.
- **Faster:** the host writes each step's changes out once for all its
  players, not once per player; players joining in the same step share one
  copy of the world; parts with the same picture and look share one
  material, so they draw together; and their pictures load in the
  background, without stalling the frame. The Hub's database uses WAL.

- **Game services act as documented:** data stores hand back each key's
  `DataStoreKeyInfo` (version, times, user ids, metadata), keep scopes
  apart, keep older versions for `GetVersionAsync` and
  `ListVersionsAsync`, and ordered stores take only whole numbers.
  Bound actions run highest priority first and stop at the first one that
  doesn't pass, and unbinding a held key cancels it. Render steps run in
  priority order. `CollectionService.TagAdded` and `TagRemoved` fire.
  Sounds fire `Played`, `Paused`, `Resumed` and `Stopped`. A newer tween
  cancels an older one moving the same thing, and booleans can be
  tweened. Text chat channels deliver messages (with `OnIncomingMessage`
  tags) and run slash commands. `GetTextSize` wraps at the frame width.
  Purchase prompts close as not bought instead of never answering, and
  badges awarded in a game stay awarded.
- **Avatar pictures:** profile pictures in the app and on the website
  are now 3D renders of your character, head and full body, redrawn
  when your look changes.
- **Imported places keep more:** attributes holding a NumberRange,
  NumberSequence, ColorSequence, Rect or CFrame, particle emitters'
  Lifetime and Speed, and parts' `CustomPhysicalProperties` now come
  across (they were dropped).
- **Materials have physics:** parts weigh, grip and bounce by their
  material (ice slides, metal is heavy; plastic is as
  before), and `CustomPhysicalProperties` sets a part's own.
- **Fixes:** attributes of the kinds above now save and reach joined
  players (they read nil before); any humanoid whose health reaches 0
  fires `Died`, not only characters; tweens have `PlaybackState`, and
  `Completed` says how they ended.
- **Phones:** menus and buttons stay clear of a notch, sounds and voice
  chat pause while Libroxel is in the background (with unsaved work kept),
  and Back on the home screen leaves the app.
- **Closed games:** on a Hub that runs its own servers, only a game's
  creator and those servers can download its place, so its server scripts
  and server storage never reach players. Copies of someone else's game
  are turned away when published, and bulk downloads of games and files
  are limited and logged.
- **Big maps stream:** each player is sent only the parts and terrain
  near them, nearest first, with far parts updated less often. Maps with
  more than 5,000 parts stream even without `StreamingEnabled`, so no
  player's computer ever gets the whole map.
- **Your games** on the Create page, in the app and on the site: change a
  game's name and description, who can play, and max players, remove it,
  or put an older version back live.
- **More of the scripting API:** joints (`GetJoints`,
  `GetConnectedParts`, `AssemblyRootPart`, `IsGrounded`), `Part:Resize`,
  collision group renames and checks, `WorldModel` raycasts and part
  queries, terrain `CopyRegion`, `PasteRegion`, `ReadVoxels` and
  `ReadVoxelChannels`, and older lowercase names like `findFirstChild`.
- **Android tablets without Vulkan** (Mali and similar) open instead of
  closing on the first frame.
- **Phones and tablets:** the game fills the screen with the status and
  navigation bars hidden (a swipe in from the edge shows them), and the
  screen stays on while playing. The on-screen keyboard types into text
  boxes, and the back button opens and closes the game's menu.
- **Touch controls** are laid out as in phone games: the stick comes up
  wherever the left thumb lands, the stick and jump button grow with the
  screen, and the game's own buttons keep their taps. The loading screen
  has an X to stop waiting.
- **Faster on phones:** automatic graphics starts low and stays in the
  middle, without the effects that cost phones most, and 32-bit Android
  uses the chip's vector maths.
- **Touch input for scripts:** `TouchStarted`, `TouchMoved`,
  `TouchEnded`, `TouchTap`, `TouchTapInWorld`, `TouchLongPress`,
  `TouchPan`, `TouchPinch`, `TouchRotate`, `TouchSwipe`,
  `LastInputTypeChanged`, and InputBegan/InputChanged/InputEnded for
  fingers. Games can hide the stick and jump button with `ModalEnabled`,
  `GuiService.TouchControlsEnabled` or `DevTouchMovementMode` Scriptable.
- **More touch APIs on phones:** `ContextActionService:BindAction` touch
  buttons (with `SetTitle` and `SetPosition`), `HapticService` vibration on
  Android, and `TouchTap` and `TouchLongPress` on GUI objects.
- **Sharper and faster on phones:** the 3D view draws with fewer pixels
  than the screen has while menus and text stay sharp, and Libroxel's logo
  shows on its blue while it starts. On iPhones and iPads the home bar
  fades away while playing and swipes from an edge reach the game first.
- **Voice chat** in multiplayer games, for players 13 and up whose parent
  settings allow chat. The 🎤 button turns the mic on; click a name to mute.
- **Languages:** the home screen and the editor in Chinese (Simplified),
  Spanish, Portuguese (Brazil) and French, picked with the 🌐 button or
  following the computer's language. API names stay in English.
- **Streaming:** `Workspace.StreamingEnabled`,
  `StreamingTargetRadius`, `StreamingMinRadius`, `StreamOutBehavior`,
  `Model.ModelStreamingMode`, `Player.ReplicationFocus` and
  `Player:RequestStreamAroundAsync`. Places saved with them keep them.
- **Multiplayer:** every connection is encrypted, direct joins by address
  included. Long messages are compressed, so joining a big game sends up to
  ten times less. The host refuses impossible moves (teleports and speed
  hacks), limits how much a joined computer may send, and hangs up on ones
  that never say hello. Two players on one spawn no longer push each other
  up into the sky. Older copies can't play with this one; they're told so.
- **Unsaved work** is copied every minute and offered back after a crash.
- **Screen readers** (Narrator, VoiceOver, Orca) read the menus and panels
  on Windows, macOS and Linux.
- **ARM builds** for Windows on ARM and 64-bit ARM Linux, with their own
  updates.
- **New game art and sounds:** the chess, checkers and four-in-a-row
  pieces, the cards and table cloth are redrawn, and every game
  sound is made in code, replacing the GPL and AGPL ones. Chess has four
  sound sets (wood, glass, retro, digital), and chess and checkers have
  wooden pieces too. Games using the older sound names still work.
- `Model:AddPersistentPlayer` and `RemovePersistentPlayer`.
- The editor's help for each class is translated too.
- The desktop Mac apps build on `macos-15`, where Macs are easier to get.
- Hide and seek's seeker bots search spot by spot instead of at random.
- The website no longer shows "falsefalse" in the top bar.

## 0.1.5 (2026-11-23)

- The Android app opens on 32-bit tablets and phones again. Luau's JIT is
  left out of 32-bit ARM builds, where it never ran anyway.
- Tag releases build their Mac and iOS apps after `main`'s build of the
  same commit, so the two runs don't wait on the same Macs.

## 0.1.4 (2026-11-23)

- **Android and iOS apps**, signed for Google Play and TestFlight, with
  Android copies from GitHub updating themselves. 32-bit ARM Android builds
  were added (these didn't open until 0.1.5).
- **Accounts:** recovery codes, password reset by email and signing out
  everywhere, in the app and on the website. Birthdays, parent approval and
  parent settings, and a strict chat filter for kids.
- **Social:** messages between friends, groups (roles, a wall, group games
  and badges), likes, favorites and comments on games, and a Profile tab.
- **Finding games:** Charts, Continue and Recommended on the home screen,
  and creator analytics on the website's Create tab.
- **Moderation:** a dashboard with warnings, mutes, timed bans and a log.
- **Crashes:** a crash screen and Report buttons on errors. Crash reports
  and usage stats go to the Hub, with a stats page for its owners.
- **Look:** warmer, more vivid lighting, the camera on the head with your
  own body fading in first person, and F11 for fullscreen. The version is
  shown on the home screen and in the window title.
- **Fixes:** eyes and hats stay on other players' heads, prompts work for
  joined players, and big menus no longer blank the screen.

## 0.1.3 (2026-11-22)

- Big games can be published: uploads are compressed, up to 100 MB.
- Battle royale: an airship drop, tiered loot, shields, building and storm
  phases.
- A Games tab, and the avatar drawn from one shared file.
- Riders keep facing their seat.

## 0.1.2 (2026-11-22)

- Parts no longer blink out when they merge, and far shadows are fixed.
- The website stays on the same version as the Hub, with a privacy page,
  clean addresses and a sitemap.

## 0.1.1 (2026-11-22)

- The app updates itself from releases. Windows and Mac builds can be
  signed.
- Join with your account and avatar. The Hub's game list shows in the app
  and on the website, and games are kept on the Hub and fetched on Play.
- Esc opens a game menu instead of leaving.
- Fixes for map flicker, kart stutter, first person, walking, and scripts
  running out of memory in big games.

## 0.1.0 (2026-11-21)

The first release.

- The editor, Luau scripting, physics, and playing together over join
  codes.
- The Hub: accounts with passwords and two-step sign-in, friends,
  publishing, server lists, rate limits and the official Hub at
  hub.libroxel.com.
- The libroxel.com website, where Play opens the app.
- Starter games: an arcade kart race, chess, checkers, four in a row, Kings in
  the Corner, Tag, Hide and seek and Battle royale.
- Installers for Windows, macOS and Linux.
