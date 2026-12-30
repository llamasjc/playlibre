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

/// Scripts come across objects nothing holds at every stage of a collection:
/// each time it must be the one object for that instance, and a working one.
#[test]
fn objects_read_from_a_property_while_garbage_is_collected_are_whole() {
    let rt = runtime();
    rt.run(
        "Folder",
        r#"
        local leaves = {}
        for i = 1, 3000 do
            local folder = Instance.new("Folder")
            folder.Name = "f" .. i
            folder.Parent = workspace
            local leaf = Instance.new("IntValue")
            leaf.Value = i
            leaf.Parent = folder
            leaves[i] = leaf
        end
        local seed = 5
        local function rand(n)
            seed = (seed * 1103515245 + 12345) % 2147483648
            return seed // 65536 % n + 1
        end
        local kept = {}
        game:GetService("RunService").Heartbeat:Connect(function()
            -- (Nothing holds the folders but the stack.)
            for _ = 1, 150 do
                local i = rand(3000)
                local folder = leaves[i].Parent
                assert(folder.Name == "f" .. i, "found the wrong object")
                assert(rawequal(folder, leaves[i].Parent), "one instance has two objects")
                kept[rand(300)] = folder
            end
            for _, folder in kept do
                assert(rawequal(folder, folder:FindFirstChildOfClass("IntValue").Parent), "a kept object was made again")
            end
        end)
        "#,
    )
    .unwrap();
    rt.collect_garbage();
    // Little room, so that one collection follows another, a bit each frame.
    rt.set_memory_limit(rt.used_memory() / 2 * 3);
    for _ in 0..1500 {
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn objects_found_again_while_garbage_is_collected_are_whole() {
    let rt = runtime();
    rt.run(
        "Folder",
        r#"
        local folder = Instance.new("Folder")
        folder.Parent = workspace
        for i = 1, 6000 do
            local value = Instance.new("IntValue")
            value.Name = "v" .. i
            value.Value = i
            value.Parent = folder
        end
        local seed = 11
        local function rand(n)
            seed = (seed * 1103515245 + 12345) % 2147483648
            return seed // 65536 % n + 1
        end
        local kept = {}
        game:GetService("RunService").Heartbeat:Connect(function()
            -- (Nothing holds these but the stack.)
            for _ = 1, 60 do
                local i = rand(6000)
                local value = folder:FindFirstChild("v" .. i)
                assert(value.Value == i and value.Parent == folder, "found the wrong object")
                assert(value == folder["v" .. i], "one instance has two objects")
                kept[rand(500)] = value
            end
            if rand(20) == 1 then
                local all = folder:GetChildren()
                for i, value in all do
                    assert(value.Name == "v" .. value.Value, "a list has a broken object")
                end
                for _, value in kept do
                    assert(table.find(all, value), "a kept object isn't the one in the list")
                end
            end
        end)
        "#,
    )
    .unwrap();
    rt.collect_garbage();
    // Little room, so that one collection follows another, a bit each frame.
    rt.set_memory_limit(rt.used_memory() / 2 * 3);
    for _ in 0..1500 {
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// A script's object goes when nothing holds it, and what a script keeps by
/// it goes with it.
#[test]
fn objects_nothing_holds_are_collected() {
    let rt = runtime();
    rt.run(
        "Holder",
        r#"
        _G.seen = setmetatable({}, { __mode = "k" })
        for i = 1, 5000 do
            local part = Instance.new("Part")
            part.Parent = workspace
            _G.seen[part] = i
            if i <= 10 then _G.first = _G.first or {}; _G.first[i] = part end
        end
        "#,
    )
    .unwrap();
    rt.collect_garbage();
    rt.collect_garbage();
    rt.run(
        "Check",
        r#"
        local left = 0
        for part, i in _G.seen do
            left += 1
            assert(_G.first[i] == part, "only those held are left")
        end
        assert(left == 10, "left " .. left)
        local found = 0
        for _, part in workspace:GetChildren() do
            if _G.seen[part] then found += 1 end
        end
        assert(found == 10, "the held ones are found again, got " .. found)
        "#,
    )
    .unwrap();
}

/// Instances that take the place of freed ones get objects of their own.
#[test]
fn objects_of_freed_instances_are_not_found_again() {
    let rt = runtime();
    for _ in 0..5 {
        rt.run(
            "Churn",
            r#"
            for i = 1, 2000 do
                local part = Instance.new("Part")
                part.Name = "old"
                part:Destroy()
            end
            "#,
        )
        .unwrap();
        rt.collect_garbage();
        let gone: Vec<_> = {
            let tree = rt.tree().borrow();
            tree.destroyed_in(0..tree.len_slots()).collect()
        };
        assert!(rt.held(&gone).is_empty(), "nothing holds them");
        rt.tree().borrow_mut().purge(&gone);
        rt.run(
            "Again",
            r#"
            local model = Instance.new("Model")
            for i = 1, 2000 do
                local part = Instance.new("Part")
                part.Name = "new" .. i
                part.Parent = model
            end
            for i, part in model:GetChildren() do assert(part.Name == "new" .. i) end
            model:Destroy()
            "#,
        )
        .unwrap();
    }
}

#[test]
fn a_tween_gives_the_one_object_of_its_instance() {
    let rt = runtime();
    rt.run(
        "Tween",
        r#"
        local part = Instance.new("Part")
        local tween = game:GetService("TweenService"):Create(part, TweenInfo.new(1), { Transparency = 1 })
        assert(tween.Instance == part, "it is the same object")
        "#,
    )
    .unwrap();
}

/// Big tables that don't hold their keys, their values or either: entries
/// go when what they are about is garbage, and only then, whatever scripts do
/// to the table while the collector is part of the way through it.
fn weak_churn(mode: &str) {
    finish(&format!(
        r#"
        local MODE = "{mode}"
        local weak_keys, weak_values = MODE:find("k") ~= nil, MODE:find("v") ~= nil
        local seed = 5
        local function rand(n)
            seed = (seed * 1103515245 + 12345) % 2147483648
            return seed // 65536 % n + 1
        end
        local meta = {{ __mode = MODE }}
        local t = setmetatable({{}}, meta)
        local live, next_id = {{}}, 0
        -- Every key and value is {{ id, {{ id }} }}, so a freed one shows.
        local function whole(x, id)
            return type(x) == "table" and x[1] == id and type(x[2]) == "table" and x[2][1] == id
        end
        local function add(hold)
            next_id += 1
            local k, v = {{ next_id, {{ next_id }} }}, {{ next_id, {{ next_id }} }}
            t[k] = v
            if hold then live[#live + 1] = {{ k, v }} end
        end
        local function drop(i)
            live[i] = live[#live]
            live[#live] = nil
        end
        local function check(e)
            local v = t[e[1]]
            assert(v == e[2] and whole(v, e[1][1]) and whole(e[1], v[1]), "a held entry was lost")
        end
        local function check_all()
            for _, e in live do check(e) end
            for k, v in t do assert(whole(k, v[1]) and whole(v, k[1]), "a freed thing is in the table") end
        end
        for i = 1, 6000 do add(true) end
        for round = 1, 30000 do
            local what = rand(10)
            if what <= 3 then
                add(true)
            elseif what <= 5 then
                add(false)
            elseif what <= 8 and #live > 4000 then
                drop(rand(#live))
            elseif what == 9 then
                -- Out and in again.
                local e = live[rand(#live)]
                check(e)
                t[e[1]] = nil
                t[e[1]] = e[2]
            else
                -- A new value or key for a held one.
                local e = live[rand(#live)]
                local id = e[1][1]
                if rand(2) == 1 then
                    e[2] = {{ id, {{ id }} }}
                else
                    t[e[1]] = nil
                    e[1] = {{ id, {{ id }} }}
                end
                t[e[1]] = e[2]
            end
            if round % 500 == 0 then check_all() end
            if round % 700 == 0 then task.wait() end
            if round % 6000 == 0 then
                -- No longer weak for a while, then weak again.
                setmetatable(t, nil)
                for i = 1, 300 do add(true) end
                task.wait()
                setmetatable(t, meta)
            end
            if round % 9000 == 0 then
                table.clear(t)
                for _, e in live do t[e[1]] = e[2] end
            end
        end
        check_all()
        "#
    ));
}

#[test]
fn big_tables_with_weak_keys_survive_changes_while_collected() {
    weak_churn("k");
}

#[test]
fn big_tables_with_weak_values_survive_changes_while_collected() {
    weak_churn("v");
}

#[test]
fn big_tables_with_weak_keys_and_values_survive_changes_while_collected() {
    weak_churn("kv");
}

#[test]
fn big_weak_tables_lose_garbage_and_nothing_else() {
    let rt = runtime();
    rt.run(
        "Holder",
        r#"
        _G.keys = setmetatable({}, { __mode = "k" })
        _G.values = setmetatable({}, { __mode = "v" })
        _G.held = {}
        for i = 1, 20000 do
            local x = { i }
            _G.keys[x] = { i }
            _G.values[i] = x
            _G.values["k" .. i] = "text stays" .. i
            if i % 100 == 0 then _G.held[i] = x end
        end
        "#,
    )
    .unwrap();
    rt.collect_garbage();
    rt.run(
        "Check",
        r#"
        local keys, values, texts = 0, 0, 0
        for x, v in _G.keys do
            keys += 1
            assert(_G.held[x[1]] == x and v[1] == x[1])
        end
        for i, x in _G.values do
            if type(i) == "string" then
                texts += 1
                assert(x == "text stays" .. i:sub(2))
            else
                values += 1
                assert(_G.held[i] == x)
            end
        end
        assert(keys == 200 and values == 200 and texts == 20000, `{keys} {values} {texts}`)
        "#,
    )
    .unwrap();
}

/// The same with the collector a small step further after every few changes, and
/// tables so full that every few new keys lay them out anew, sometimes
/// smaller.
#[test]
fn full_weak_tables_keep_what_is_held() {
    let lua = mlua::Lua::new();
    let step = lua.create_function(|lua, ()| lua.gc_step()).unwrap();
    lua.load(
        r#"
        local step = ...
        for _, mode in { "k", "v", "kv" } do
            local t, held = setmetatable({}, { __mode = mode }), {}
            local function put(i)
                held[i] = { { i }, { i, { i } } }
                t[held[i][1]] = held[i][2]
            end
            local function check()
                for _, e in held do
                    local v = t[e[1]]
                    assert(v == e[2] and v[2][1] == e[1][1], "a held entry was lost")
                end
                for k, v in t do
                    assert(k[1] == v[1] and v[2][1] == v[1], "a freed thing is in the table")
                end
            end
            for i = 1, 1950 do put(i) end
            for round = 1, 60000 do
                local i = round * 31 % 1950 + 1
                if round % 40 == 0 then
                    -- (Left to the collector.)
                    put(i)
                else
                    t[held[i][1]] = nil
                    put(i)
                end
                if round % 10 == 0 then step() end
                if round % 700 == 0 then
                    for i = 200, 1950 do t[held[i][1]] = nil end
                    for i = 200, 1950 do
                        put(i)
                        if i % 10 == 0 then step() end
                    end
                end
                if round % 500 == 0 then check() end
            end
            check()
        end
        "#,
    )
    .call::<()>(step)
    .unwrap();
}

/// What building a world leaves behind goes soon after, even when the game
/// makes hardly anything new from then on.
#[test]
fn leftovers_go_while_a_quiet_game_plays() {
    const MB: usize = 1024 * 1024;
    let rt = runtime();
    rt.run(
        "Builder",
        r#"
        _G.kept = {}
        for i = 1, 300000 do _G.kept[i] = { i, i } end
        local junk = {}
        for i = 1, 1500000 do junk[i] = { i, i } end
        "#,
    )
    .unwrap();
    let built = rt.used_memory();
    for _ in 0..60 * 90 {
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
    let after = rt.used_memory();
    rt.collect_garbage();
    let kept = rt.used_memory();
    assert!(built > kept + 80 * MB, "it left a lot behind: {built}, {kept} of it kept");
    assert!(after < kept + 8 * MB, "that is gone: {after}, {kept} kept");
    rt.run("Check", "for i = 1, 300000 do assert(_G.kept[i][2] == i) end").unwrap();
}

#[test]
fn garbage_made_every_frame_is_collected_between_frames() {
    let rt = runtime();
    rt.run(
        "Churn",
        r#"
        game:GetService("RunService").Heartbeat:Connect(function()
            for i = 1, 20000 do
                local t = { i, tostring(i) }
            end
        end)
        "#,
    )
    .unwrap();
    let mut peak = 0;
    for _ in 0..600 {
        let errors = rt.step(1.0 / 60.0);
        assert!(errors.is_empty(), "{errors:?}");
        peak = peak.max(rt.used_memory());
    }
    assert!(peak < 64 * 1024 * 1024, "{peak}");
}
