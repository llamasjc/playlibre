use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_engine::video::{Clip, Clocks, Player};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const CLIP: &[u8] = include_bytes!("video/clip.mpg");
const DT: f64 = 1.0 / 60.0;

#[test]
fn a_clip_reads_its_size_length_and_sound() {
    let clip = Clip::from_bytes(CLIP).unwrap();
    assert_eq!((clip.width, clip.height), (96, 64));
    assert_eq!(clip.fps, 25.0);
    assert_eq!(clip.frames, 50);
    assert!((clip.length() - 2.0).abs() < 1e-9);

    use bevy::audio::{AudioSource, Decodable, Source};
    let source = AudioSource { bytes: clip.audio.clone().unwrap().into() };
    let decoder = source.decoder();
    let rate = decoder.sample_rate().get();
    let samples = decoder.count();
    assert_eq!(rate, 44_100);
    assert!(samples > 70_000, "{samples} samples");
}

#[test]
fn seeking_shows_the_same_picture_as_playing_through() {
    let clip = std::sync::Arc::new(Clip::from_bytes(CLIP).unwrap());
    let mut through = Player::new(clip.clone());
    let mut t = 0.0;
    while t < 1.5 {
        through.show(t, 8);
        t += DT;
    }
    through.show(1.5, 8);
    let mut jumped = Player::new(clip.clone());
    jumped.show(1.9, 64);
    assert!(jumped.show(1.5, 64));
    assert_eq!(through.rgba, jumped.rgba);
    assert!(through.rgba.chunks(4).any(|p| p[0] > 200 && p[1] < 60));
    let first = Player::new(clip).rgba;
    assert_ne!(first, through.rgba);
}

#[test]
fn a_video_frame_plays_loops_and_ends() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video");
    playlibre_engine::pictures::set_folders(vec![dir]);
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::Script, "Show").unwrap();
    tree.set_parent(script, Some(tree.workspace())).unwrap();
    tree.set(
        script,
        Property::Source,
        PropertyValue::String(
            r#"
            local gui = Instance.new("SurfaceGui")
            local part = Instance.new("Part")
            part.Anchored = true
            part.Parent = workspace
            gui.Parent = part
            local v = Instance.new("VideoFrame")
            v.Name = "Screen"
            v.Video = "clip.mpg"
            v.Parent = gui
            assert(v.ClassName == "VideoFrame" and not v.Playing and not v.IsLoaded)
            v.Loaded:Connect(function() print("loaded", v.TimeLength, v.Resolution.X, v.IsLoaded) end)
            v.Played:Connect(function(id) print("played " .. id) end)
            v.Ended:Connect(function() print("ended", v.Playing, v.TimePosition) end)
            v.DidLoop:Connect(function() print("looped") end)
            v:Play()
            "#
            .into(),
        ),
    )
    .unwrap();
    let mut session = start_on(tree, false).unwrap();
    let shared = session.runtime().tree().clone();
    let mut clocks = Clocks::default();
    let mut log: Vec<String> = Vec::new();
    let mut run = |session: &mut playlibre_engine::session::PlaySession, seconds: f64| {
        for _ in 0..(seconds / DT) as usize {
            session.step(DT as f32, CharacterInput::default());
            let (events, restarts) = clocks.step(&mut shared.borrow_mut(), DT);
            for id in restarts {
                session.restart_sound(id);
            }
            for (id, event, video) in events {
                session.video_event(id, event.name(), &video);
            }
        }
        session.take_log().into_iter().map(|e| e.text).collect::<Vec<_>>()
    };
    log.extend(run(&mut session, 1.0));
    let frame = playlibre_engine::video::video_frames(&shared.borrow())[0];
    let at = playlibre_engine::video::time_position(&shared.borrow(), frame);
    assert!(at > 0.9 && at < 1.1, "{at}");
    let heard = playlibre_engine::sounds::audible_sounds(&shared.borrow(), None);
    assert!(heard.iter().any(|(id, s)| *id == frame && s.playing && s.name.ends_with("clip.mpg")));
    log.extend(run(&mut session, 1.5));
    assert!(
        log.iter()
            .any(|l| l.starts_with("loaded") && l.contains('2') && l.contains("96") && l.ends_with("true")),
        "{log:?}"
    );
    assert!(log.contains(&"played clip.mpg".to_owned()), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("ended") && l.contains("false")), "{log:?}");
    assert!(!log.contains(&"looped".to_owned()));

    session
        .runtime()
        .run(
            "Again",
            "local v = workspace.Part.SurfaceGui.Screen v.Looped = true v.TimePosition = 1.5 v:Play()",
        )
        .unwrap();
    log.extend(run(&mut session, 1.0));
    assert!(log.contains(&"looped".to_owned()), "{log:?}");
    let at = playlibre_engine::video::time_position(&shared.borrow(), frame);
    assert!(at > 0.4 && at < 0.6, "{at}");
}

/// Every way a video frame can come, go or change is noticed, though the
/// tree keeps the list of them between frames.
#[test]
fn video_frames_are_heard_as_they_come_and_go() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video");
    playlibre_engine::pictures::set_folders(vec![dir]);
    let mut tree = InstanceTree::new();
    let store = tree.service(ClassKind::ReplicatedStorage).unwrap();
    let players = tree.service(ClassKind::Players).unwrap();
    let screen = tree.create(ClassKind::Folder, "PlayerGui").unwrap();
    tree.set_parent(screen, Some(players)).unwrap();
    let frame = tree.create(ClassKind::Frame, "Screen").unwrap();
    let text = |s: &str| Some(PropertyValue::String(s.into()));
    let heard = |tree: &InstanceTree| {
        let sounds = playlibre_engine::sounds::sounds_heard(tree, None, |_| false);
        sounds.into_iter().map(|(id, s)| (id, s.playing)).collect::<Vec<_>>()
    };
    tree.set_extra(frame, "Video", text("clip.mpg")).unwrap();
    tree.set_extra(frame, "Playing", Some(PropertyValue::Bool(true))).unwrap();
    tree.set_parent(frame, Some(screen)).unwrap();
    assert!(heard(&tree).is_empty(), "a plain frame");
    // Its class arrives after it does, as it can from a host.
    tree.set_extra(frame, playlibre_instance::STAND_IN, text("VideoFrame")).unwrap();
    assert_eq!(heard(&tree), [(frame, true)]);
    tree.set_extra(frame, "Playing", Some(PropertyValue::Bool(false))).unwrap();
    assert_eq!(heard(&tree), [(frame, false)]);
    // Kept in storage it isn't shown or heard.
    tree.set_parent(frame, Some(store)).unwrap();
    assert!(heard(&tree).is_empty());
    tree.set_parent(frame, Some(tree.workspace())).unwrap();
    assert_eq!(heard(&tree), [(frame, false)]);
    tree.set_parent(frame, Some(screen)).unwrap();
    tree.destroy(screen).unwrap();
    assert!(heard(&tree).is_empty());
}
