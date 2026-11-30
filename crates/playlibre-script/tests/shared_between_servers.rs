//! `MessagingService` and `MemoryStoreService` as the public API docs
//! describe them, on one server and shared between servers.

use playlibre_script::ScriptRuntime;
use playlibre_script::playlibre_bus::{GameBus, Message};

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts")
}

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn memory_stores_on_one_server() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local mss = game:GetService("MemoryStoreService")
        local board = mss:GetSortedMap("board")
        print(board:SetAsync("ana", { wins = 1 }, 60, 5), board:SetAsync("ana", { wins = 2 }, 60, 7))
        board:SetAsync("sam", "x", 60, 7)
        board:SetAsync("kim", "y", 60, "text")
        board:SetAsync("lee", "z", 60)
        local value, sort = board:GetAsync("ana")
        print(value.wins, sort, board:GetAsync("nobody"))
        local keys = {}
        for _, row in board:GetRangeAsync(Enum.SortDirection.Ascending, 10) do
            table.insert(keys, row.key .. "=" .. tostring(row.sortKey))
        end
        print(table.concat(keys, " "))
        local top = board:GetRangeAsync(Enum.SortDirection.Descending, 2)
        print(top[1].key, top[2].key, board:GetSizeAsync())
        local after = board:GetRangeAsync(Enum.SortDirection.Ascending, 10, { key = "ana", sortKey = 7 })
        print(#after, after[1].key)
        print(board:UpdateAsync("count", function(old, sort)
            return (old or 0) + 1, 3
        end, 60))
        print(board:UpdateAsync("count", function() return nil end, 60))
        print((pcall(function() board:SetAsync("k", "v", 99999999) end)))

        local hash = mss:GetHashMap("h")
        for i = 1, 5 do hash:SetAsync("k" .. i, i, 60) end
        local pages = hash:ListItemsAsync(2)
        local seen = 0
        while true do
            seen += #pages:GetCurrentPage()
            if pages.IsFinished then break end
            pages:AdvanceToNextPageAsync()
        end
        print(seen, hash:GetAsync("k3"), hash:GetSizeAsync())

        local q = mss:GetQueue("q", 30)
        q:AddAsync("low", 60, 0)
        q:AddAsync("high", 60, 9)
        local items, id = q:ReadAsync(1, false, 0)
        print(items[1], q:GetSizeAsync(), q:GetSizeAsync(true))
        q:RemoveAsync(id)
        print(q:GetSizeAsync(), #(q:ReadAsync(5, true, 0)))
    "#,
    );
    assert_eq!(
        printed(&rt),
        [
            "false true",
            "2 7 nil nil",
            "ana=7 sam=7 kim=text lee=nil",
            "lee kim 4",
            "3 sam",
            "1 3",
            "nil",
            "false",
            "5 3 5",
            "high 2 1",
            "1 0",
        ]
    );
}

/// Stands in for the Hub: carries every linked server's messages and
/// memory store calls to one shared [`GameBus`].
struct FakeHub {
    bus: GameBus,
    seen: Vec<Option<u64>>,
}

impl FakeHub {
    fn new(servers: usize) -> Self {
        Self { bus: GameBus::new(), seen: vec![None; servers] }
    }

    fn pump(&mut self, servers: &[&ScriptRuntime]) {
        for (n, rt) in servers.iter().enumerate() {
            let me = format!("server{n}");
            let (messages, ops) = rt.take_bus_requests();
            for m in messages {
                self.bus.publish(&me, m, 0.0).unwrap();
            }
            for (ticket, op) in ops {
                rt.answer_bus(ticket, self.bus.run(op, 0.0));
            }
            let (seq, got, _) = self.bus.messages_after(self.seen[n], &me, &rt.bus_topics());
            self.seen[n] = Some(seq);
            let got: Vec<Message> = got;
            let errors = rt.deliver_bus_messages(&got);
            assert!(errors.is_empty(), "{errors:?}");
        }
    }

    fn play(&mut self, servers: &[&ScriptRuntime], frames: usize) {
        for _ in 0..frames {
            for rt in servers {
                let errors = rt.step(1.0 / 30.0);
                assert!(errors.is_empty(), "{errors:?}");
            }
            self.pump(servers);
        }
    }
}

#[test]
fn servers_share_messages_and_memory_stores() {
    let (a, b) = (runtime(), runtime());
    a.link_bus();
    b.link_bus();
    let mut hub = FakeHub::new(2);
    hub.pump(&[&a, &b]);
    run(
        &a,
        r#"
        local ms = game:GetService("MessagingService")
        ms:SubscribeAsync("admin", function(m)
            print("a heard", m.Data.text, type(m.Sent))
        end)
        task.spawn(function()
            local board = game:GetService("MemoryStoreService"):GetSortedMap("board")
            board:SetAsync("ana", 10, 60, 10)
            for _ = 1, 5 do
                board:UpdateAsync("total", function(old) return (old or 0) + 1 end, 60)
            end
            print("a done")
        end)
    "#,
    );
    run(
        &b,
        r#"
        task.spawn(function()
            local mss = game:GetService("MemoryStoreService")
            local board = mss:GetSortedMap("board")
            for _ = 1, 5 do
                board:UpdateAsync("total", function(old) return (old or 0) + 1 end, 60)
            end
            mss:GetQueue("match"):AddAsync({ player = 7 }, 60)
            print("b done")
        end)
    "#,
    );
    hub.play(&[&a, &b], 30);
    assert_eq!(printed(&a), ["a done"]);
    assert_eq!(printed(&b), ["b done"]);

    // A message from b reaches a (and not b, which doesn't subscribe).
    run(&b, r#"game:GetService("MessagingService"):PublishAsync("admin", { text = "restart soon" })"#);
    hub.play(&[&a, &b], 2);
    assert_eq!(printed(&a), ["a heard restart soon number"]);
    assert!(printed(&b).is_empty());

    // b sees what a put in, and both servers' updates counted.
    run(
        &b,
        r#"
        task.spawn(function()
            local mss = game:GetService("MemoryStoreService")
            local board = mss:GetSortedMap("board")
            print(board:GetAsync("ana"), board:GetAsync("total"))
            local q = mss:GetQueue("match")
            local items, id = q:ReadAsync(1, false, 5)
            print(items[1].player)
            q:RemoveAsync(id)
            print(q:GetSizeAsync())
        end)
    "#,
    );
    hub.play(&[&a, &b], 30);
    assert_eq!(printed(&b), ["10 10 nil", "7", "0"]);
}

#[test]
fn messages_have_the_documented_limits() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local ms = game:GetService("MessagingService")
        print(pcall(ms.PublishAsync, ms, string.rep("t", 81), 1))
        print(pcall(ms.PublishAsync, ms, "t", string.rep("x", 1100)))
        print(pcall(ms.PublishAsync, ms, "t", { a = 1 }))
    "#,
    );
    let out = printed(&rt);
    assert!(out[0].starts_with("false"), "{out:?}");
    assert!(out[1].starts_with("false"), "{out:?}");
    assert_eq!(out[2], "true");
}
