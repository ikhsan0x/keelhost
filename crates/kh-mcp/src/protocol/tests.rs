use super::*;

fn current(method: &str, params: Value) -> Value {
    let mut params = params;
    params["_meta"] = json!({VERSION_KEY: CURRENT, CAPABILITIES_KEY: {}});
    json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params})
}

/// Reads a message with the headers `keel mcp` puts on it, after `edit`.
fn over(message: &Value, edit: impl Fn(&mut Vec<(&'static str, String)>)) -> Incoming {
    let mut sent = headers_of(message);
    edit(&mut sent);
    let get = |name: &str| {
        sent.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    };
    let headers = Headers {
        version: get(VERSION_HEADER),
        method: get(METHOD_HEADER),
        name: get(NAME_HEADER),
    };
    read(message.to_string().as_bytes(), &headers)
}

fn done(incoming: Incoming) -> Reply {
    match incoming {
        Incoming::Done(reply) => reply,
        other => panic!("not answered: {other:?}"),
    }
}

fn code(incoming: Incoming) -> (u16, i64) {
    let reply = done(incoming);
    (reply.status, reply.body["error"]["code"].as_i64().unwrap())
}

#[test]
fn a_current_client_needs_no_handshake() {
    let r = done(over(&current("server/discover", json!({})), |_| ()));
    let result = &r.body["result"];
    assert_eq!((r.status, &r.body["id"]), (200, &json!(7)));
    assert_eq!(result["supportedVersions"], json!([CURRENT]));
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["_meta"][SERVER_KEY]["name"], "keelhost");
    assert!(result["ttlMs"].is_u64() && result["cacheScope"] == "private");

    let call = current(
        "tools/call",
        json!({"name": "get_app", "arguments": {"app": "blog"}}),
    );
    let Incoming::CallTool {
        open,
        name,
        arguments,
    } = over(&call, |_| ())
    else {
        panic!("not a call")
    };
    assert_eq!(
        (name.as_str(), &arguments["app"]),
        ("get_app", &json!("blog"))
    );
    let r = open.text("fine", false).body;
    assert_eq!(r["result"]["content"][0]["text"], "fine");
    assert_eq!(r["result"]["resultType"], "complete");
}

#[test]
fn a_current_request_must_agree_with_its_headers() {
    let call = current("tools/call", json!({"name": "get_app"}));
    for name in [VERSION_HEADER, METHOD_HEADER, NAME_HEADER] {
        let lost = over(&call, |h| h.retain(|(n, _)| *n != name));
        assert_eq!(code(lost), (400, -32020), "{name} is missing");
        let other = over(&call, |h| {
            for (n, v) in h {
                if *n == name {
                    *v = "2026-07-29".into();
                }
            }
        });
        assert_eq!(code(other), (400, -32020), "{name} differs");
    }
    // The body lost its `_meta`, but the header says which rules hold.
    let mut bare = call.clone();
    bare["params"].as_object_mut().unwrap().remove("_meta");
    let headers = Headers {
        version: Some(CURRENT),
        ..Headers::default()
    };
    assert_eq!(
        code(read(bare.to_string().as_bytes(), &headers)),
        (400, -32602)
    );
    let mut no_capabilities = call;
    no_capabilities["params"]["_meta"] = json!({VERSION_KEY: CURRENT});
    assert_eq!(code(over(&no_capabilities, |_| ())), (400, -32602));
}

#[test]
fn an_unknown_version_is_told_the_known_one() {
    let mut m = current("tools/list", json!({}));
    m["params"]["_meta"][VERSION_KEY] = json!("2027-01-01");
    let r = done(over(&m, |_| ()));
    assert_eq!(r.status, 400);
    assert_eq!(r.body["error"]["code"], -32022);
    assert_eq!(
        r.body["error"]["data"],
        json!({"supported": [CURRENT], "requested": "2027-01-01"})
    );
}

#[test]
fn an_earlier_client_gets_its_handshake() {
    for (asked, given) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2025-11-25"),
    ] {
        let m = json!({"jsonrpc": "2.0", "id": "a", "method": "initialize",
            "params": {"protocolVersion": asked, "capabilities": {}}});
        assert!(headers_of(&m).is_empty());
        let result = done(over(&m, |_| ())).body["result"].clone();
        assert_eq!(result["protocolVersion"], given);
        assert_eq!(result["serverInfo"]["name"], "keelhost");
        assert!(result.get("resultType").is_none());
    }
    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(over(&ready, |_| ()), Incoming::Notification);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(done(over(&ping, |_| ())).body["result"], json!({}));
    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let later = Headers {
        version: Some("2025-11-25"),
        ..Headers::default()
    };
    let Incoming::ListTools(open) = read(list.to_string().as_bytes(), &later) else {
        panic!("not a list")
    };
    assert_eq!(open.tools(vec![]).body["result"], json!({"tools": []}));
    let old = Headers {
        version: Some("2025-03-26"),
        ..Headers::default()
    };
    assert_eq!(code(read(list.to_string().as_bytes(), &old)), (400, -32600));
}

#[test]
fn nonsense_is_refused() {
    let none = Headers::default();
    for (body, expected) in [
        ("{oops", (400, -32700)),
        ("[]", (400, -32600)),
        (r#"{"id":1}"#, (400, -32600)),
        (r#"{"id":null,"method":"ping"}"#, (400, -32600)),
        (r#"{"id":1.5,"method":"ping"}"#, (400, -32600)),
        (r#"{"id":1,"method":"resources/list"}"#, (200, -32601)),
        (r#"{"id":1,"method":"tools/call"}"#, (200, -32602)),
    ] {
        assert_eq!(code(read(body.as_bytes(), &none)), expected, "{body}");
    }
    // The handshake does not exist any more in the current revision.
    for method in ["initialize", "ping", "resources/list"] {
        let r = over(&current(method, json!({})), |_| ());
        assert_eq!(code(r), (404, -32601), "{method}");
    }
}

#[test]
fn odd_names_survive_the_header() {
    for name in ["get_app", "名前", " padded ", "=?base64?x?=", "a\nb"] {
        let sent = encode(name);
        assert!(sent.bytes().all(|b| matches!(b, 0x20..=0x7e)), "{sent}");
        assert_eq!(decode(&sent).as_deref(), Some(name));
    }
    assert_eq!(decode("=?base64?*?="), None);
}
