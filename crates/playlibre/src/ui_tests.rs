//! The editor's actions, done one after another as the buttons and keys do
//! them, with no window.

use super::*;
use playlibre_instance::{CFrame, Vec3 as V};

fn place(text: &InstanceTree) -> String {
    place::save(text).unwrap()
}

struct Desk {
    engine: EngineState,
    editor: Editor,
    now: f64,
}

impl Desk {
    fn new(tree: InstanceTree) -> Self {
        Self { engine: EngineState::new(tree), editor: Editor::default(), now: 0.0 }
    }

    fn act(&mut self, action: Action) {
        apply(action, &mut self.engine, &mut self.editor, self.now);
        self.settle();
    }

    /// As from a button: asks before losing changes.
    fn ask(&mut self, next: Next) {
        next.go_or_ask(&mut self.engine, &mut self.editor, self.now);
    }

    fn settle(&mut self) {
        self.now += 1.0;
        self.editor.history.tick(self.now, false);
    }

    fn text(&self) -> String {
        place(&self.engine.tree.borrow())
    }

    fn named(&self, name: &str) -> Option<InstanceId> {
        let tree = self.engine.tree.borrow();
        tree.descendants(tree.root()).unwrap().into_iter().find(|id| tree.name(*id) == Ok(name))
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("playlibre-editor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A context with the app's fonts, which are there from its second frame.
fn context() -> egui::Context {
    let ctx = egui::Context::default();
    frame(&ctx, vec![], |ui| {
        crate::theme::install(ui.ctx());
    });
    ctx
}

/// One frame of `ui`, with `events`.
fn frame(ctx: &egui::Context, events: Vec<egui::Event>, mut ui: impl FnMut(&mut egui::Ui)) {
    ctx.begin_pass(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
        events,
        ..Default::default()
    });
    let mut root = egui::Ui::new(
        ctx.clone(),
        "root".into(),
        egui::UiBuilder::new().layer_id(egui::LayerId::background()).max_rect(ctx.content_rect()),
    );
    ui(&mut root);
    let _ = ctx.end_pass();
}

fn key(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

#[test]
fn opening_another_game_asks_about_unsaved_changes() {
    let dir = scratch("leaving");
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::InsertShape(PartShape::Ball));
    for next in [
        Next::Action(Action::New),
        Next::Action(Action::Open(dir.join("other.lrx"))),
        Next::Pick(crate::menu::Pick::Join { code: "x".into(), name: "y".into() }),
    ] {
        desk.ask(next);
        assert!(desk.editor.leaving.take().is_some(), "asked first");
        assert!(desk.named("Ball").is_some(), "and nothing is lost");
    }
    // Things that keep the game open don't ask, nor does a saved game.
    desk.ask(Next::Action(Action::Insert(ClassKind::Folder)));
    desk.settle();
    assert!(desk.editor.leaving.is_none() && desk.named("Folder").is_some());
    desk.act(Action::SaveTo(dir.join("mine.lrx")));
    desk.ask(Next::Action(Action::New));
    assert!(desk.editor.leaving.is_none() && desk.named("Ball").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn games_are_saved_where_they_can_be_opened_again() {
    assert_eq!(save_path("/a/my game"), Some(PathBuf::from("/a/my game.lrx")));
    assert_eq!(save_path(" /a/tower v1.2 "), Some(PathBuf::from("/a/tower v1.2.lrx")));
    assert_eq!(save_path("/a/place.rbxl"), Some(PathBuf::from("/a/place.rbxl.lrx")));
    assert_eq!(save_path("/a/b.LRX"), Some(PathBuf::from("/a/b.LRX")));
    assert_eq!(save_path("  "), None);
    let dir = scratch("paths");
    let mut desk = Desk::new(templates::blank());
    desk.editor.imported_from = Some(dir.join("My Factory.rbxl"));
    let path = suggested_path(&desk.editor);
    assert!(path.file_name().unwrap().to_string_lossy().starts_with("My Factory"), "{path:?}");
    assert!(!path.exists());
    let to = save_path(&dir.join("tower v1.2").display().to_string()).unwrap();
    desk.act(Action::SaveTo(to.clone()));
    assert!(!desk.editor.dirty && to.exists());
    assert_eq!(open_path(&dir.join("tower v1.2").display().to_string()), to);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left beside it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_save_that_fails_leaves_the_file_whole() {
    let dir = scratch("whole");
    let path = dir.join("game.lrx");
    write_game(&path, "first").unwrap();
    write_game(&path, "second").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
    #[cfg(unix)]
    {
        let link = dir.join("link.lrx");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        write_game(&link, "third").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "third");
        // A full disk: /dev/full takes nothing.
        if std::path::Path::new("/dev/full").exists() {
            std::os::unix::fs::symlink("/dev/full", dir.join("game.lrx.part")).unwrap();
            assert!(write_game(&path, &"x".repeat(100_000)).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "third");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_game_doesnt_get_the_last_ones_breakpoints() {
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::Insert(ClassKind::Script));
    let script = desk.editor.open_script.unwrap();
    desk.editor.breakpoints.entry(script).or_default().insert(1);
    desk.editor.renaming = Some((script, "x".into()));
    desk.act(Action::New);
    assert!(desk.editor.breakpoints.is_empty());
    assert!(desk.editor.renaming.is_none() && desk.editor.open_script.is_none());
}

#[test]
fn undo_lets_go_of_what_it_removes() {
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::Insert(ClassKind::Script));
    desk.act(Action::Undo);
    assert_eq!((desk.editor.selection, desk.editor.open_script), (None, None));
}

#[test]
fn a_model_file_that_cant_be_read_changes_nothing() {
    let dir = scratch("broken");
    let bad = dir.join("bad.rbxm");
    std::fs::write(&bad, "not a model").unwrap();
    std::fs::write(dir.join("bad.obj"), "nothing").unwrap();
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::InsertShape(PartShape::Ball));
    desk.act(Action::Undo);
    let before = desk.text();
    desk.act(Action::InsertModelFile(bad));
    desk.act(Action::ImportMesh(dir.join("bad.obj")));
    // Half of this one can be read.
    let half = r#"{"format":"playlibre-place","version":1,"children":[{"class":"part","name":"Half"},{"class":"dragon"}]}"#;
    desk.act(Action::InsertMarketModel("half".into(), half.into()));
    assert_eq!(desk.text(), before, "nothing half added");
    desk.act(Action::Redo);
    assert!(desk.named("Ball").is_some(), "what was undone can still be redone");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keys_in_a_game_are_the_games() {
    let ctx = context();
    let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
    let pressed = |editor: &mut Editor, playing: bool, k: Key, m: Modifiers| {
        let mut actions = Vec::new();
        frame(&ctx, vec![key(k, m)], |ui| shortcuts(ui.ctx(), editor, playing, &mut actions));
        actions.len()
    };
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::InsertShape(PartShape::Ball));
    let editor = &mut desk.editor;
    let keys = [
        (Key::N, ctrl),
        (Key::S, ctrl),
        (Key::D, ctrl),
        (Key::Z, ctrl),
        (Key::G, ctrl),
        (Key::Delete, Modifiers::NONE),
        (Key::F5, Modifiers::NONE),
    ];
    for (k, m) in keys {
        assert_eq!(pressed(editor, false, k, m), 1, "{k:?} in the editor");
        editor.player_mode = true;
        assert_eq!(pressed(editor, true, k, m), 0, "{k:?} in a game from Home");
        assert!(editor.dialog.is_none());
        editor.joined_from_editor = true;
        let stops = usize::from(k == Key::F5);
        assert_eq!(pressed(editor, true, k, m), stops, "{k:?} in a play test");
        (editor.player_mode, editor.joined_from_editor) = (false, false);
    }
    editor.joined_from_editor = true;
    editor.file = Some("/a/b.lrx".into());
    assert_eq!(pressed(editor, true, Key::S, ctrl), 1, "a play test of a saved game can be saved");
}

#[test]
fn only_changes_to_the_games_screens_draw_the_ui_again() {
    let mut tree = InstanceTree::new();
    let screens = tree.create(ClassKind::Folder, "PlayerGui").unwrap();
    let label = tree.create(ClassKind::TextLabel, "Label").unwrap();
    let part = tree.create(ClassKind::Part, "Part").unwrap();
    tree.set_parent(label, Some(screens)).unwrap();
    tree.set_parent(part, Some(tree.workspace())).unwrap();
    let read = |tree: &InstanceTree| (tree.touched_len(), tree.arranged_len());
    let from = read(&tree);
    tree.set(part, Property::Transparency, PropertyValue::Number(0.5)).unwrap();
    assert!(!screens_changed(&tree, Some(screens), from));
    tree.set(label, Property::Text, PropertyValue::String("Hi".into())).unwrap();
    assert!(screens_changed(&tree, Some(screens), from));
    let from = read(&tree);
    assert!(!screens_changed(&tree, Some(screens), from));
    tree.destroy(label).unwrap();
    assert!(screens_changed(&tree, Some(screens), from));
}

#[test]
fn picking_a_part_opens_the_explorer_down_to_it() {
    let mut desk = Desk::new(templates::blank());
    let deep = {
        let mut tree = desk.engine.tree.borrow_mut();
        let mut at = tree.workspace();
        for i in 0..6 {
            let folder = tree.create(ClassKind::Folder, format!("Level {i}")).unwrap();
            tree.set_parent(folder, Some(at)).unwrap();
            at = folder;
        }
        let part = tree.create(ClassKind::Part, "Deep").unwrap();
        tree.set_parent(part, Some(at)).unwrap();
        part
    };
    desk.editor.selection = Some(deep);
    desk.editor.reveal_selection = true;
    let ctx = context();
    let tree = desk.engine.tree.borrow();
    for _ in 0..60 {
        frame(&ctx, vec![], |ui| {
            explorer(ui, &tree, &mut desk.editor, &mut Vec::new());
        });
    }
    assert!(!desk.editor.reveal_selection, "its row was on screen");
}

#[test]
fn models_are_copied_beside_themselves() {
    let mut desk = Desk::new(templates::blank());
    desk.act(Action::InsertKart);
    let kart = desk.editor.selection.unwrap();
    let (at, size) = viewport::group_box(&desk.engine.tree.borrow(), kart).unwrap();
    desk.act(Action::Duplicate(kart));
    let copy = desk.editor.selection.unwrap();
    assert_ne!(copy, kart);
    let (to, _) = viewport::group_box(&desk.engine.tree.borrow(), copy).unwrap();
    assert!((to.y - at.y - size.y).abs() < 1e-3, "{at} {to} {size}");
    let turned = desk.text();
    desk.act(Action::Rotate90(copy));
    assert_ne!(desk.text(), turned);
    // Services can't be copied, and trying isn't an edit.
    desk.editor.dirty = false;
    let ws = desk.engine.tree.borrow().workspace();
    desk.act(Action::Duplicate(ws));
    desk.act(Action::Group(ws));
    assert!(!desk.editor.dirty);
}

/// A steady stream of random numbers.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % sides.max(1)
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.roll(from.len())]
    }
}

/// Hundreds of random edits on every starter game: nothing crashes, every
/// state saves and opens the same, undoing all of it gives the game back
/// as it was, and a play test leaves no trace.
#[test]
fn random_editing_never_breaks_a_game() {
    let games = crate::starter_games::STARTER_GAMES;
    let at = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                loop {
                    let n = at.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(game) = games.get(n) else { return };
                    edit_at_random(game.name, (game.build)(), n as u64 + 1);
                }
            });
        }
    });
}

/// The first lines where two saved games differ, or nothing.
fn difference(one: &str, other: &str) -> Option<String> {
    let at = one.lines().zip(other.lines()).position(|(a, b)| a != b);
    let at = at.or((one != other).then(|| one.lines().count().min(other.lines().count())))?;
    let lines = |text: &str| {
        let from = at.saturating_sub(12);
        text.lines().skip(from).take(18).collect::<Vec<_>>().join("\n")
    };
    Some(format!("line {at}:\n{}\n--- against ---\n{}", lines(one), lines(other)))
}

fn edit_at_random(name: &str, tree: InstanceTree, seed: u64) {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let dir = scratch(&name.replace(' ', "-"));
    let mut desk = Desk::new(tree);
    // Play tests keep their saved data beside the game's file.
    desk.editor.file = Some(dir.join("game.lrx"));
    let ctx = context();
    let start = desk.text();
    let mut done = Vec::new();
    for step in 0..150 {
        let all = {
            let tree = desk.engine.tree.borrow();
            tree.descendants(tree.root()).unwrap()
        };
        let some = dice.pick(&all);
        if dice.roll(3) == 0 {
            desk.editor.selection = Some(some);
        }
        let selected = desk.editor.selection.unwrap_or(some);
        let class = dice.pick(INSERTABLE);
        let shape = dice.pick(SHAPES).0;
        let point = V::new(dice.roll(60) as f32 - 30.0, dice.roll(10) as f32, dice.roll(60) as f32 - 30.0);
        let up = V::new(0.0, 1.0, 0.0);
        let action = match dice.roll(20) {
            0 | 1 => Action::Insert(class),
            2 | 3 => Action::InsertInto(class, some),
            4 => Action::InsertShape(shape),
            5 | 6 => Action::Delete(selected),
            7 | 8 => Action::Duplicate(selected),
            9 => Action::Group(selected),
            10 => Action::Ungroup(selected),
            11 => Action::Rotate90(selected),
            12 => Action::ToggleAnchor(selected),
            13 => Action::Reparent(selected, some),
            14 => Action::Rename(selected, format!("Name {step}")),
            15 => Action::InsertNpc,
            16 => Action::InsertKart,
            17 => Action::Brush(point, up),
            18 => Action::Undo,
            _ => Action::Redo,
        };
        let what = match &action {
            Action::Insert(c) => format!("insert {c:?}"),
            Action::InsertInto(c, _) => {
                format!("insert {c:?} into {:?}", desk.engine.tree.borrow().class(some))
            }
            Action::Delete(_) => "delete".into(),
            Action::Duplicate(_) => "duplicate".into(),
            Action::Group(_) => "group".into(),
            Action::Ungroup(_) => "ungroup".into(),
            Action::Reparent(..) => "reparent".into(),
            Action::Undo => "undo".into(),
            Action::Redo => "redo".into(),
            _ => "other".into(),
        };
        done.push(what);
        let told = || format!("{name}, after {:?}", &done[done.len().saturating_sub(6)..]);
        desk.act(action);
        if dice.roll(4) == 0 {
            let id = dice.pick(&all);
            let mut tree = desk.engine.tree.borrow_mut();
            let motion = CFrame::new(point, playlibre_instance::Rotation::from_orientation(up * 30.0));
            if tree.exists(id) && viewport::group_box(&tree, id).is_some() {
                desk.editor.history.begin_edit(&tree, desk.now);
                viewport::move_group(&mut tree, id, motion);
            }
        }
        desk.settle();
        if let Some(id) = desk.editor.selection {
            assert!(desk.engine.tree.borrow().exists(id), "{}: a dead selection", told());
        }
        // The panels draw it.
        frame(&ctx, vec![], |ui| {
            let mut tree = desk.engine.tree.borrow_mut();
            explorer(ui, &tree, &mut desk.editor, &mut Vec::new());
            properties(ui, &mut desk.editor, &mut tree, desk.now, false, &mut Vec::new());
        });
        desk.settle();
        if step % 10 == 0 {
            let text = desk.text();
            let (back, report) = place::load(&text).unwrap_or_else(|e| panic!("{}: {e}", told()));
            assert!(report.warnings.is_empty(), "{}: {:?}", told(), report.warnings);
            if let Some(d) = difference(&text, &place(&back)) {
                panic!("{}: opens differently, {d}", told());
            }
        }
        if step % 50 == 49 {
            let before = desk.text();
            desk.act(Action::Play);
            assert!(desk.engine.is_playing(), "{}: {:?}", told(), desk.engine.log.last());
            for _ in 0..30 {
                desk.engine.session.as_mut().unwrap().step(1.0 / 60.0, Default::default());
            }
            desk.act(Action::Stop);
            (desk.editor.player_mode, desk.editor.joined_from_editor) = (false, false);
            if let Some(d) = difference(&before, &desk.text()) {
                panic!("{}: a play test changed the game, {d}", told());
            }
        }
    }
    while desk.editor.history.can_redo() {
        desk.act(Action::Redo);
    }
    let end = desk.text();
    while desk.editor.history.can_undo() {
        desk.act(Action::Undo);
    }
    if let Some(d) = difference(&start, &desk.text()) {
        panic!("{name}: undoing everything doesn't give the game back, {d}");
    }
    while desk.editor.history.can_redo() {
        desk.act(Action::Redo);
    }
    if let Some(d) = difference(&end, &desk.text()) {
        panic!("{name}: redoing everything doesn't either, {d}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
