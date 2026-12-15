//! `HttpService` web requests: off until the game allows them, server only,
//! a minute's allowance, and answers handed back by the host.

use playlibre_instance::PropertyValue;
use playlibre_script::web::{HTTP_ENABLED, MAX_REQUESTS_PER_MINUTE, WebResponse};
use playlibre_script::{NetRole, ScriptRuntime};

fn runtime(allowed: bool) -> ScriptRuntime {
    let rt = ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts");
    if allowed {
        let tree = rt.tree();
        let mut tree = tree.borrow_mut();
        let ws = tree.workspace();
        tree.set_extra(ws, HTTP_ENABLED, Some(PropertyValue::Bool(true))).unwrap();
    }
    rt
}

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

fn frames(rt: &ScriptRuntime, n: usize) {
    for _ in 0..n {
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn off_until_the_game_allows_them() {
    let rt = runtime(false);
    rt.link_web();
    run(
        &rt,
        r#"
        local http = game:GetService("HttpService")
        local ok, err = pcall(function() return http:GetAsync("https://example.com") end)
        print(ok, string.find(tostring(err), "not enabled", 1, true) ~= nil, http.HttpEnabled)
        print((pcall(function() http.HttpEnabled = true end)), http.HttpEnabled)
    "#,
    );
    assert_eq!(printed(&rt), ["false true false", "false false"]);
    assert!(rt.take_web_requests().is_empty());
}

#[test]
fn requests_go_to_the_host_and_answers_come_back() {
    let rt = runtime(true);
    rt.link_web();
    run(
        &rt,
        r#"
        local http = game:GetService("HttpService")
        print(http.HttpEnabled)
        task.spawn(function()
            print("get", http:GetAsync("https://example.com/a?b=1", false, { ["X-Key"] = "k" }))
        end)
        task.spawn(function()
            print("post", http:PostAsync("https://example.com/hook", http:JSONEncode({ a = 1 })))
        end)
        task.spawn(function()
            local r = http:RequestAsync({ Url = "https://example.com/missing", Method = "put", Body = "x" })
            print("request", r.Success, r.StatusCode, r.StatusMessage, r.Headers["content-type"], r.Body)
        end)
        task.spawn(function()
            print("failed", pcall(function() return http:GetAsync("https://example.com/missing") end))
        end)
        task.spawn(function()
            print("down", pcall(function() return http:GetAsync("https://down.example") end))
        end)
    "#,
    );
    frames(&rt, 1);
    let requests = rt.take_web_requests();
    assert_eq!(requests.len(), 5);
    let (_, get) = &requests[0];
    assert_eq!((get.method.as_str(), get.url.as_str()), ("GET", "https://example.com/a?b=1"));
    assert_eq!(get.headers, [("X-Key".to_owned(), "k".to_owned())]);
    let (_, post) = &requests[1];
    assert_eq!(post.method, "POST");
    assert_eq!(post.body, br#"{"a":1}"#);
    assert!(post.headers.contains(&("Content-Type".to_owned(), "application/json".to_owned())));
    assert_eq!(requests[2].1.method, "PUT");
    let ok = |status: u16, text: &str, body: &str| {
        Ok(WebResponse {
            status,
            status_text: text.into(),
            headers: vec![("content-type".into(), "text/plain".into())],
            body: body.as_bytes().to_vec(),
        })
    };
    rt.answer_web(requests[0].0, ok(200, "OK", "hello"));
    rt.answer_web(requests[1].0, ok(204, "No Content", ""));
    rt.answer_web(requests[2].0, ok(404, "Not Found", "nope"));
    rt.answer_web(requests[3].0, ok(404, "Not Found", "nope"));
    rt.answer_web(requests[4].0, Err("HttpError: ConnectFail".into()));
    frames(&rt, 2);
    let mut out = printed(&rt);
    out.sort();
    assert_eq!(
        out,
        [
            "down false HttpError: ConnectFail",
            "failed false HTTP 404 (Not Found)",
            "get hello",
            "post ",
            "request false 404 Not Found text/plain nope",
            "true",
        ]
    );
}

#[test]
fn bad_requests_fail_where_they_are_made() {
    let rt = runtime(true);
    rt.link_web();
    run(
        &rt,
        r#"
        local http = game:GetService("HttpService")
        local function why(f)
            local ok, err = pcall(f)
            return ok and "sent" or "refused"
        end
        print(why(function() http:GetAsync("file:///etc/passwd") end))
        print(why(function() http:GetAsync("https://user:pw@example.com/") end))
        print(why(function() http:RequestAsync({ Url = "https://example.com", Method = "CONNECT" }) end))
        print(why(function() http:RequestAsync({ Url = "https://example.com", Body = "x" }) end))
        print(why(function() http:GetAsync("https://example.com", false, { Host = "other" }) end))
        print(why(function() http:GetAsync("https://example.com", false, { ["X-A"] = "1\r\nX-B: 2" }) end))
    "#,
    );
    assert_eq!(printed(&rt), ["refused"; 6]);
    assert!(rt.take_web_requests().is_empty());
}

#[test]
fn players_computers_never_send_them() {
    let rt = runtime(true);
    rt.link_web();
    rt.set_net_role(NetRole::Client);
    run(
        &rt,
        r#"
        local ok, err = pcall(function()
            return game:GetService("HttpService"):GetAsync("https://example.com")
        end)
        print(ok, string.find(tostring(err), "server", 1, true) ~= nil)
    "#,
    );
    assert_eq!(printed(&rt), ["false true"]);
    assert!(rt.take_web_requests().is_empty());
}

#[test]
fn nothing_goes_out_where_nothing_fetches() {
    let rt = runtime(true);
    run(
        &rt,
        r#"print((pcall(function() game:GetService("HttpService"):GetAsync("https://example.com") end)))"#,
    );
    assert_eq!(printed(&rt), ["false"]);
}

#[test]
fn a_minute_allows_a_set_number() {
    let rt = runtime(true);
    rt.link_web();
    run(
        &rt,
        r#"
        local http = game:GetService("HttpService")
        _G.refused = 0
        task.spawn(function()
            for batch = 1, 6 do
                for i = 1, 100 do
                    task.spawn(function()
                        local ok, err = pcall(function() return http:GetAsync("https://example.com/" .. i) end)
                        if not ok and string.find(tostring(err), "exceeded limit", 1, true) then
                            _G.refused += 1
                        end
                    end)
                end
                task.wait()
            end
            print("refused", _G.refused)
        end)
    "#,
    );
    let mut sent = 0;
    for _ in 0..12 {
        let requests = rt.take_web_requests();
        sent += requests.len();
        for (ticket, _) in requests {
            rt.answer_web(ticket, Err("HttpError: ConnectFail".into()));
        }
        frames(&rt, 1);
    }
    assert_eq!(sent, MAX_REQUESTS_PER_MINUTE);
    assert_eq!(printed(&rt), [format!("refused {}", 600 - MAX_REQUESTS_PER_MINUTE)]);
}
