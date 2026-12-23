//! Collecting the scripts' garbage bit by bit: huge tables scanned in
//! pieces while scripts change them, and staying under the memory limit
//! without collecting everything in one frame.

use playlibre_instance::InstanceTree;
use playlibre_script::ScriptRuntime;

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap()
}

/// Runs `code` to its end, over as many frames as it waits.
fn finish(code: &str) {
    let rt = runtime();
    rt.run("Churn", &format!("{code}\n_G.done = true")).unwrap();
    for _ in 0..1000 {
        if rt.run("Check", "assert(_G.done)").is_ok() {
            return;
        }
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
    panic!("the script never got to its end");
}

/// Objects only a huge table holds must survive while the collector is part
/// of the way through that table and scripts add, move and remove entries.
/// `add` is the script's choice of key for entry `i`.
fn churn(key: &str) {
    finish(&format!(
        r#"
        local seed = 7
        local function rand(n)
            seed = (seed * 1103515245 + 12345) % 2147483648
            return seed // 65536 % n + 1
        end
        local function key(i) return {key} end
        local big, live, next = {{}}, {{}}, 0
        local function add()
            next += 1
            local k = key(next)
            big[k] = {{ next, tostring(next) .. "!" }}
            live[#live + 1] = k
        end
        for i = 1, 30000 do add() end
        local function check(k)
            local v = big[k]
            assert(type(v) == "table" and v[2] == tostring(v[1]) .. "!", "an entry was lost")
        end
        for round = 1, 60000 do
            -- Out of the table and in again under a new key, held by nothing
            -- but the stack in between.
            local at = rand(#live)
            local k = live[at]
            check(k)
            local v = big[k]
            big[k] = nil
            next += 1
            local new = key(next)
            big[new] = v
            v = nil
            live[at] = new
            if round % 4 == 0 then add() end
            local junk = {{ round, {{ round }} }}
            if round % 2000 == 0 then task.wait() end
            if round % 20000 == 0 then
                -- Shrink it, then let it grow again through every size.
                for i = #live, 3000, -1 do big[live[i]] = nil; live[i] = nil end
                for i = 1, 20000 do add() end
                for _, k in live do check(k) end
            end
        end
        for _, k in live do check(k) end
        local n = 0
        for k, v in big do n += 1; check(k) end
        assert(n == #live, "entries counted")
        "#
    ));
}

/// A map a script looked all through isn't kept in memory once it is gone,
/// however few lists scripts ask for after it.
#[test]
fn a_destroyed_map_that_was_searched_is_let_go() {
    let rt = runtime();
    rt.run(
        "Round",
        r#"
        local map = Instance.new("Model")
        for i = 1, 300 do Instance.new("Part").Parent = map end
        map.Parent = workspace
        for i = 1, 4 do assert(#map:GetDescendants() == 300) end
        map:Destroy()
        "#,
    )
    .unwrap();
    for _ in 0..5 {
        rt.step(1.0 / 60.0);
    }
    rt.collect_garbage();
    let gone = rt.tree().borrow().destroyed();
    assert_eq!(gone.len(), 301);
    assert_eq!(rt.held(&gone).len(), 0, "still held by a remembered list");
}

#[test]
fn huge_tables_keyed_by_text_survive_changes_while_collected() {
    churn(r#""k" .. i"#);
}

#[test]
fn huge_tables_keyed_by_scattered_numbers_survive_changes_while_collected() {
    churn("i * 7919.5");
}

#[test]
fn huge_tables_keyed_by_objects_survive_changes_while_collected() {
    churn("{ i }");
}

#[test]
fn huge_arrays_survive_changes_while_collected() {
    finish(
        r#"
            local list = {}
            for i = 1, 40000 do list[i] = { i } end
            for round = 1, 300 do
                -- Swaps, and moves of the whole array, while it is scanned.
                for s = 1, 200 do
                    local a, b = (round * 131 + s * 977) % #list + 1, (round * 17 + s * 53) % #list + 1
                    list[a], list[b] = list[b], list[a]
                end
                if round % 10 == 0 then table.insert(list, 1, table.remove(list)) end
                if round % 50 == 0 then
                    local copy = table.move(list, 1, #list, 1, {})
                    table.clear(list)
                    list = copy
                end
                for i = 1, 300 do local junk = { { i } } end
                if round % 20 == 0 then task.wait() end
            end
            local seen = {}
            for _, v in list do seen[v[1]] = true end
            for i = 1, 40000 do assert(seen[i], "an entry was lost") end
            "#,
    );
}

/// A table that grows is laid out anew, wherever the collector was in it.
#[test]
fn tables_that_grow_while_collected_keep_everything() {
    finish(
        r#"
        for round = 1, 60 do
            local t = {}
            for i = 1, 20000 + round * 100 do
                t["k" .. i] = { i }
                if i % 3 == 0 then t[i * 0.37] = { i } end
            end
            for i = 1, 20000 + round * 100 do
                local v = t["k" .. i]
                assert(type(v) == "table" and v[1] == i, "an entry was lost")
                if i % 3 == 0 then
                    local w = t[i * 0.37]
                    assert(type(w) == "table" and w[1] == i, "an entry was lost")
                end
            end
            task.wait()
        end
        "#,
    );
}

/// A game that keeps more than half its limit in use must not collect all
/// of it every frame, and must still stay under the limit.
#[test]
fn past_half_the_limit_garbage_goes_bit_by_bit() {
    const MB: usize = 1024 * 1024;
    let rt = runtime();
    rt.run(
        "Holder",
        r#"
        _G.kept = {}
        for i = 1, 300000 do _G.kept[i] = { i, i } end
        game:GetService("RunService").Heartbeat:Connect(function()
            for i = 1, 2000 do local junk = { i, i } end
        end)
        "#,
    )
    .unwrap();
    rt.collect_garbage();
    let kept = rt.used_memory();
    assert!(kept > 16 * MB, "the game keeps a lot in use: {kept}");
    let limit = kept / 5 * 8;
    rt.set_memory_limit(limit);

    let (mut dropped, mut before) = (0, kept);
    let mut most = 0;
    for _ in 0..1500 {
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
        let used = rt.used_memory();
        dropped += usize::from(used + MB / 2 < before);
        most = most.max(used);
        before = used;
    }
    assert!(most > kept + MB, "garbage may pile up for some frames, most in use was {most} of {kept}");
    assert!(dropped < 300, "it was all collected at once in {dropped} of 1500 frames");
    assert!(most < limit, "it stays under the limit: {most} of {limit}");
}
