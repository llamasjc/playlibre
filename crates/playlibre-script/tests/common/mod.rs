//! Running scripts in a game of their own and reading what they print.
#![allow(dead_code)]

use playlibre_script::ScriptRuntime;

pub fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts")
}

pub fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

pub fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

pub fn steps(rt: &ScriptRuntime, n: usize) {
    for _ in 0..n {
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}
