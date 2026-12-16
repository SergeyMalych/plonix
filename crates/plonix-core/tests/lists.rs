//! Your own payload lists through the API: save, use in a run, rename,
//! delete, make one with Claude, and agents kept out.

mod common;

use plonix_core::paths::Home;
use serde_json::{Value, json};

fn call(base: &str, auth: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = ureq::request(method, &format!("{base}{path}")).set("Authorization", auth);
    let r = match body {
        Some(b) => req.send_json(b),
        None => req.call(),
    };
    match r {
        Ok(r) => (r.status(), r.into_json().unwrap_or(Value::Null)),
        Err(ureq::Error::Status(c, r)) => (c, r.into_json().unwrap_or(Value::Null)),
        Err(e) => panic!("{e}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn your_lists_are_saved_used_renamed_made_with_claude_and_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = Home { root: dir.path().join("home") };

    // A stand-in `claude` that answers with a list in a fenced block.
    let fake = dir.path().join("fake-claude");
    let answer = json!({ "type": "assistant", "message": { "id": "m1", "content": [{ "type": "text", "text": "```text\n/admin\n/rails/info\n/admin\n```\nCommon Rails paths." }] } });
    let result = json!({ "type": "result", "subtype": "success", "session_id": "s1", "usage": { "input_tokens": 10, "output_tokens": 5 } });
    std::fs::write(&fake, format!("#!/bin/sh\nif [ \"$1\" = --help ]; then echo '--append-system-prompt'; exit 0; fi\nprintf '%s\\n' '{answer}' '{result}'\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("PLONIX_CLAUDE", &fake) };

    let r = common::open(&home, "lists", None).await;
    let base = format!("http://{}", r.api_addr);
    let auth = format!("Bearer {}", r.token);
    let agent = format!("Bearer {}", r.agent_token);

    tokio::task::spawn_blocking(move || {
        let api = |m: &str, p: &str, b: Option<Value>| call(&base, &auth, m, p, b);

        // Save an uploaded list; it is offered first, as one of yours.
        let (st, saved) = api("POST", "/api/run/lists", Some(json!({ "title": "Rails paths", "source": "file", "values": ["/admin", "", "/users\r"] })));
        assert_eq!(st, 200, "{saved}");
        let id = saved["id"].as_str().unwrap().to_string();
        assert_eq!(id, "my-rails-paths");
        assert_eq!(saved["count"], 2);
        let (_, v) = api("GET", "/api/run/lists", None);
        let first = &v["lists"][0];
        assert_eq!((first["id"].as_str(), first["mine"].as_bool(), first["pack"].as_str()), (Some("my-rails-paths"), Some(true), Some("Your lists")));
        assert_eq!(first["sample"], json!(["/admin", "/users"]));

        // A bad list is refused with a reason.
        let (st, e) = api("POST", "/api/run/lists", Some(json!({ "title": "x", "values": [] })));
        assert_eq!(st, 400);
        assert!(e["error"].as_str().unwrap_or_default().contains("no values"), "{e}");

        // Every value, for editing or downloading.
        let (_, all) = api("GET", &format!("/api/run/lists/{id}"), None);
        assert_eq!(all["values"], json!(["/admin", "/users"]));

        // Rename keeps the id.
        let (st, _) = api("PUT", &format!("/api/run/lists/{id}"), Some(json!({ "title": "Old Rails paths" })));
        assert_eq!(st, 200);
        let (_, v) = api("GET", "/api/run/lists", None);
        assert_eq!(v["lists"][0]["title"], "Old Rails paths");

        // Agents can neither save, change nor ask for a list.
        let as_agent = |m: &str, p: &str, b: Option<Value>| call(&format!("http://{}", r.api_addr), &agent, m, p, b).0;
        assert_eq!(as_agent("POST", "/api/run/lists", Some(json!({ "title": "x", "values": ["a"] }))), 403);
        assert_eq!(as_agent("DELETE", &format!("/api/run/lists/{id}"), None), 403);
        assert_eq!(as_agent("POST", "/api/run/lists/ask", Some(json!({ "describe": "x" }))), 403);

        // Claude makes a list; repeats are dropped.
        let (st, e) = api("POST", "/api/run/lists/ask", Some(json!({ "describe": "" })));
        assert_eq!(st, 400, "{e}");
        let (st, asked) = api("POST", "/api/run/lists/ask", Some(json!({ "describe": "Rails paths", "url": "https://shop.test/x", "method": "GET", "position": "path segment", "value": "x" })));
        assert_eq!(st, 200, "{asked}");
        let run = asked["id"].as_str().unwrap();
        let mut got = Value::Null;
        for _ in 0..200 {
            let (_, snap) = api("GET", &format!("/api/run/lists/ask/{run}"), None);
            if snap["status"] != "running" {
                got = snap;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(got["values"], json!(["/admin", "/rails/info"]), "{got}");

        // A built-in list is removed, then restored.
        let (st, _) = api("DELETE", "/api/run/lists/digits", None);
        assert_eq!(st, 200);
        let (_, v) = api("GET", "/api/run/lists", None);
        assert!(v["lists"].as_array().unwrap().iter().all(|l| l["id"] != "digits"), "{v}");
        assert_eq!(v["hidden"][0]["id"], "digits");
        assert_eq!(api("DELETE", "/api/run/lists/nope", None).0, 404);
        let (_, r) = api("POST", "/api/run/lists/restore", Some(json!({})));
        assert_eq!(r["restored"], 1);
        let (_, v) = api("GET", "/api/run/lists", None);
        assert!(v["lists"].as_array().unwrap().iter().any(|l| l["id"] == "digits"));

        // Delete.
        let (st, _) = api("DELETE", &format!("/api/run/lists/{id}"), None);
        assert_eq!(st, 200);
        let (st, _) = api("DELETE", &format!("/api/run/lists/{id}"), None);
        assert_eq!(st, 404);
        let (_, v) = api("GET", "/api/run/lists", None);
        assert!(v["lists"].as_array().unwrap().iter().all(|l| l["mine"] != true), "{v}");
    })
    .await
    .unwrap();
}
