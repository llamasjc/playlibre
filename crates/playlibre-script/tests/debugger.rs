use std::collections::{BTreeSet, HashMap};

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::{ScriptRuntime, Step};

fn runtime(source: &str, lines: &[u32]) -> (ScriptRuntime, InstanceId) {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    let script = tree.create(ClassKind::Script, "Main").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(script, Some(workspace)).unwrap();
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    rt.set_breakpoints(HashMap::from([(script, lines.iter().copied().collect::<BTreeSet<u32>>())]));
    (rt, script)
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

const SOURCE: &str = "local total = 0
local function add(n)
\tlocal doubled = n * 2
\ttotal += doubled
\treturn doubled
end
for i = 1, 3 do
\tadd(i)
end
print(total)
";

#[test]
fn stops_at_a_breakpoint_and_shows_locals() {
    let (rt, script) = runtime(SOURCE, &[4]);
    assert!(rt.run_tree_scripts().is_empty());
    let pause = rt.debug_pause().unwrap();
    assert_eq!((pause.script, pause.line), (script, 4));
    assert!(pause.variables.contains(&("doubled".to_owned(), "2".to_owned())), "{:?}", pause.variables);
    assert_eq!(pause.stack.iter().map(|f| f.line).collect::<Vec<_>>(), [4, 8]);
    assert_eq!(rt.debug_eval("doubled + total"), "2");
    assert_eq!(rt.debug_eval("n, total, nope"), "1, 0, nil");
    assert!(printed(&rt).is_empty());
    assert!(rt.debug_resume(Step::Continue).is_empty());
    assert_eq!(rt.debug_pause().unwrap().line, 4);
    assert_eq!(rt.debug_eval("total"), "2");
    rt.debug_resume(Step::Continue);
    rt.debug_resume(Step::Continue);
    assert!(rt.debug_pause().is_none());
    assert_eq!(printed(&rt), ["12"]);
}

#[test]
fn steps_over_into_and_out() {
    let (rt, _) = runtime(SOURCE, &[8]);
    rt.run_tree_scripts();
    assert_eq!(rt.debug_pause().unwrap().line, 8);
    rt.debug_resume(Step::Into);
    assert_eq!(rt.debug_pause().unwrap().line, 3);
    rt.debug_resume(Step::Over);
    assert_eq!(rt.debug_pause().unwrap().line, 4);
    rt.debug_resume(Step::Out);
    assert_eq!(rt.debug_pause().unwrap().line, 8);
    rt.debug_resume(Step::Over);
    assert_eq!(rt.debug_pause().unwrap().line, 8);
    rt.set_breakpoints(HashMap::new());
    rt.debug_resume(Step::Over);
    assert_eq!(rt.debug_pause().unwrap().line, 10);
    rt.debug_resume(Step::Continue);
    assert!(rt.debug_pause().is_none());
    assert_eq!(printed(&rt), ["12"]);
}

#[test]
fn waits_and_errors_still_work() {
    let (rt, _) = runtime("task.wait(0.1)\nlocal x = 5\nerror(\"boom \" .. x)\n", &[2]);
    assert!(rt.run_tree_scripts().is_empty());
    assert!(rt.debug_pause().is_none());
    rt.step(0.2);
    assert_eq!(rt.debug_pause().unwrap().line, 2);
    let errors = rt.debug_resume(Step::Continue);
    assert!(errors.iter().any(|e| e.message.contains("Main:3: boom 5")), "{errors:?}");
}
