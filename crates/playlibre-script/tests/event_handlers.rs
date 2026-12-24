//! Many handlers on one event: each runs by itself, whatever the others do.

use playlibre_instance::{Change, ClassKind, InstanceTree, Property, PropertyValue};
use playlibre_script::{ScriptError, ScriptRuntime};

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(InstanceTree::new()).expect("runtime starts")
}

fn run(rt: &ScriptRuntime, src: &str) {
    rt.run("test", src).unwrap_or_else(|err| panic!("script failed: {err}"));
}

/// Fires the events of everything changed so far.
fn pump(rt: &ScriptRuntime) -> Vec<ScriptError> {
    let mut changes: Vec<Change> = Vec::new();
    rt.tree().borrow_mut().take_changes(&mut changes);
    rt.fire_changes(&changes)
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn one_handler_waiting_or_failing_leaves_the_others_alone() {
    let rt = runtime();
    run(
        &rt,
        r#"
        workspace.DescendantAdded:Connect(function(d) print("first", d.Name) end)
        workspace.DescendantAdded:Connect(function(d) task.wait(0.1) print("waited", d.Name) end)
        workspace.DescendantAdded:Connect(function(d) error("no " .. d.Name) end)
        workspace.DescendantAdded:Connect(function(d)
            local me = coroutine.running()
            task.defer(function() task.spawn(me, "back") end)
            print("yielded", coroutine.yield(), d.Name)
        end)
        workspace.DescendantAdded:Connect(function(d) print("last", d.Name) return 1, 2, 3 end)
        for _, name in { "A", "B" } do
            local f = Instance.new("Folder")
            f.Name = name
            f.Parent = workspace
        end
        "#,
    );
    let errors = pump(&rt);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].message.contains("no A") && errors[1].message.contains("no B"), "{errors:?}");
    assert_eq!(printed(&rt), ["first A", "last A", "first B", "last B"]);
    let mut later = Vec::new();
    for _ in 0..4 {
        assert!(rt.step(0.05).is_empty());
        later.extend(printed(&rt));
    }
    later.sort();
    assert_eq!(later, ["waited A", "waited B", "yielded back A", "yielded back B"]);
}

#[test]
fn connections_changed_by_a_handler_count_from_the_next_event() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local second
        workspace.ChildAdded:Once(function(c)
            print("once", c.Name)
            second:Disconnect()
            workspace.ChildAdded:Connect(function(c) print("new", c.Name) end)
        end)
        second = workspace.ChildAdded:Connect(function(c) print("second", c.Name) end)
        for _, name in { "A", "B" } do
            local f = Instance.new("Folder")
            f.Name = name
            f.Parent = workspace
        end
        "#,
    );
    assert!(pump(&rt).is_empty());
    assert_eq!(printed(&rt), ["once A", "second A"]);
    run(&rt, r#"local f = Instance.new("Folder") f.Name = "C" f.Parent = workspace"#);
    assert!(pump(&rt).is_empty());
    assert_eq!(printed(&rt), ["new C"]);
}

#[test]
fn a_destroyed_scripts_handlers_stop_and_others_go_on() {
    let mut tree = InstanceTree::new();
    let home = tree.service(ClassKind::ServerScriptService).unwrap();
    let mut scripts = Vec::new();
    for name in ["One", "Two"] {
        let s = tree.create(ClassKind::Script, name).unwrap();
        let source = format!(r#"workspace.ChildAdded:Connect(function(c) print("{name}", c.Name) end)"#);
        tree.set(s, Property::Source, PropertyValue::String(source)).unwrap();
        tree.set_parent(s, Some(home)).unwrap();
        scripts.push(s);
    }
    let rt = ScriptRuntime::new_with_tree(tree).expect("runtime starts");
    assert!(rt.run_tree_scripts().is_empty());
    pump(&rt);
    let add = |name: &str| {
        let mut tree = rt.tree().borrow_mut();
        let (f, workspace) = (tree.create(ClassKind::Folder, name).unwrap(), tree.workspace());
        tree.set_parent(f, Some(workspace)).unwrap();
        f
    };
    let a = add("A");
    assert!(pump(&rt).is_empty());
    let mut heard = printed(&rt);
    heard.sort();
    assert_eq!(heard, ["One A", "Two A"]);
    // Something else destroyed: both still listen.
    rt.tree().borrow_mut().destroy(a).unwrap();
    add("B");
    assert!(pump(&rt).is_empty());
    assert_eq!(printed(&rt).len(), 2);
    // One of the scripts destroyed: only the other does.
    rt.tree().borrow_mut().destroy(scripts[0]).unwrap();
    add("C");
    assert!(pump(&rt).is_empty());
    assert_eq!(printed(&rt), ["Two C"]);
}

#[test]
fn a_destroyed_instances_connections_end() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local f = Instance.new("Folder")
        f.Parent = workspace
        local keep = workspace.ChildRemoved:Connect(function(c) print("removed", c.Name) end)
        local gone = {
            f.ChildAdded:Connect(print), f.ChildAdded:Connect(print), f.Changed:Connect(print),
            f.AncestryChanged:Connect(function(_, parent) print("moved to", parent) end),
        }
        f:Destroy()
        task.delay(0.01, function()
            for _, c in gone do print(c.Connected) end
            print(keep.Connected)
        end)
        "#,
    );
    pump(&rt);
    let mut lines = printed(&rt);
    rt.step(0.05);
    lines.extend(printed(&rt));
    assert_eq!(lines[lines.len() - 5..], ["false", "false", "false", "false", "true"], "{lines:?}");
    assert!(lines.iter().any(|l| l == "removed Folder"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "moved to nil"), "{lines:?}");
}
