//! One JSON-RPC message in, at most one out.
//!
//! Revision 2026-07-28 has no handshake: every request says which version it
//! speaks. Clients of earlier revisions open with `initialize`. Neither
//! leaves anything to remember between two requests, so both work over the
//! same stateless endpoint.

use data_encoding::BASE64;
use serde_json::{Map, Value, json};

use crate::INSTRUCTIONS;

/// The revision without a handshake.
const CURRENT: &str = "2026-07-28";
/// Revisions with a handshake, newest first. 2025-03-26 is missing because
/// its clients may send several messages at once.
const EARLIER: &[&str] = &["2025-11-25", "2025-06-18"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const HEADER_MISMATCH: i32 = -32020;
const UNSUPPORTED_VERSION: i32 = -32022;

/// How long a client may keep the list of tools. Short, because the owner
/// can replace the token at any time.
const TOOLS_TTL_MS: u32 = 60_000;
const DISCOVER_TTL_MS: u32 = 3_600_000;

/// The names of the HTTP headers that repeat parts of the body.
pub const VERSION_HEADER: &str = "mcp-protocol-version";
pub const METHOD_HEADER: &str = "mcp-method";
pub const NAME_HEADER: &str = "mcp-name";

/// The MCP headers of a request, as they arrived.
#[derive(Debug, Clone, Copy, Default)]
pub struct Headers<'a> {
    pub version: Option<&'a str>,
    pub method: Option<&'a str>,
    pub name: Option<&'a str>,
}

/// An answer and its HTTP status.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

/// A request that waits for its answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    id: Value,
    current: bool,
}

/// What a message asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Nothing to answer.
    Notification,
    /// Answered without looking at the server, or wrong.
    Done(Reply),
    ListTools(Open),
    CallTool {
        open: Open,
        name: String,
        arguments: Value,
    },
}

fn error(id: Option<&Value>, status: u16, code: i32, message: &str, data: Option<Value>) -> Reply {
    let mut body = json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}});
    if let Some(id) = id {
        body["id"] = id.clone();
    }
    if let Some(data) = data {
        body["error"]["data"] = data;
    }
    Reply { status, body }
}

fn server_info() -> Value {
    json!({"name": "keelhost", "title": "Keelhost", "version": env!("CARGO_PKG_VERSION")})
}

impl Open {
    fn result(self, mut result: Value) -> Reply {
        if self.current {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({SERVER_KEY: server_info()});
        }
        Reply {
            status: 200,
            body: json!({"jsonrpc": "2.0", "id": self.id, "result": result}),
        }
    }

    /// The tools this caller may use.
    pub fn tools(self, tools: Vec<Value>) -> Reply {
        let mut result = json!({"tools": tools});
        if self.current {
            result["ttlMs"] = json!(TOOLS_TTL_MS);
            // It depends on the token.
            result["cacheScope"] = json!("private");
        }
        self.result(result)
    }

    /// The outcome of a tool. `failed` tells the model that it did not work;
    /// `text` then says why.
    pub fn text(self, text: &str, failed: bool) -> Reply {
        self.result(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
    }

    pub fn unknown_tool(self) -> Reply {
        let message = "there is no such tool";
        error(Some(&self.id), 200, INVALID_PARAMS, message, None)
    }

    fn discover(self) -> Reply {
        self.result(json!({
            "supportedVersions": [CURRENT],
            "capabilities": {"tools": {}},
            "instructions": INSTRUCTIONS,
            "ttlMs": DISCOVER_TTL_MS,
            "cacheScope": "private",
        }))
    }

    fn initialize(self, params: &Map<String, Value>) -> Reply {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = EARLIER
            .iter()
            .find(|v| Some(**v) == asked)
            .unwrap_or(&EARLIER[0]);
        self.result(json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": server_info(),
            "instructions": INSTRUCTIONS,
        }))
    }
}

/// Reads one message. `headers` are those of the HTTP request it came in.
pub fn read(body: &[u8], headers: &Headers<'_>) -> Incoming {
    let refuse = |code, message| Incoming::Done(error(None, 400, code, message, None));
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        return refuse(PARSE_ERROR, "the body is not JSON");
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return refuse(INVALID_REQUEST, "send one JSON-RPC request at a time");
    };
    let id = match message.get("id") {
        None => return Incoming::Notification,
        Some(id) if id.is_string() || id.is_i64() || id.is_u64() => id,
        Some(_) => return refuse(INVALID_REQUEST, "the id must be a string or a whole number"),
    };
    let nothing = Map::new();
    let params = message.get("params").and_then(Value::as_object);
    let params = params.unwrap_or(&nothing);
    let meta = params.get("_meta").and_then(Value::as_object);
    let version = meta.and_then(|m| m.get(VERSION_KEY));
    // A header alone also marks a request of the current revision, one that
    // lost its `_meta`.
    let current = version.is_some() || headers.version.is_some_and(|v| v >= CURRENT);
    if current && let Err(reply) = check_current(id, method, params, headers) {
        return Incoming::Done(reply);
    }
    if !current && headers.version.is_some_and(|v| !EARLIER.contains(&v)) {
        let message = "this protocol version is not supported";
        return Incoming::Done(error(Some(id), 400, INVALID_REQUEST, message, None));
    }
    let open = Open {
        id: id.clone(),
        current,
    };
    match (method, current) {
        ("server/discover", true) => Incoming::Done(open.discover()),
        ("initialize", false) => Incoming::Done(open.initialize(params)),
        ("ping", false) => Incoming::Done(open.result(json!({}))),
        ("tools/list", _) => Incoming::ListTools(open),
        ("tools/call", _) => match params.get("name").and_then(Value::as_str) {
            Some(name) => Incoming::CallTool {
                open,
                name: name.to_owned(),
                arguments: params.get("arguments").cloned().unwrap_or(json!({})),
            },
            None => {
                let message = "a call needs the name of a tool";
                Incoming::Done(error(Some(id), 200, INVALID_PARAMS, message, None))
            }
        },
        _ => {
            let status = if current { 404 } else { 200 };
            let message = "method not found";
            Incoming::Done(error(Some(id), status, METHOD_NOT_FOUND, message, None))
        }
    }
}

/// What revision 2026-07-28 asks of every request.
fn check_current(
    id: &Value,
    method: &str,
    params: &Map<String, Value>,
    headers: &Headers<'_>,
) -> Result<(), Reply> {
    let refuse = |code, message: &str| Err(error(Some(id), 400, code, message, None));
    let meta = params.get("_meta").and_then(Value::as_object);
    let field = |key| meta.and_then(|m| m.get(key));
    let Some(version) = field(VERSION_KEY).and_then(Value::as_str) else {
        return refuse(INVALID_PARAMS, "_meta has no protocol version");
    };
    if !field(CAPABILITIES_KEY).is_some_and(Value::is_object) {
        return refuse(INVALID_PARAMS, "_meta has no client capabilities");
    }
    let name = match method {
        "tools/call" => params.get("name").and_then(Value::as_str),
        _ => None,
    };
    if headers.version != Some(version) {
        return refuse(HEADER_MISMATCH, "MCP-Protocol-Version differs from _meta");
    }
    if headers.method != Some(method) {
        return refuse(HEADER_MISMATCH, "Mcp-Method differs from the method");
    }
    if let Some(name) = name
        && headers.name.and_then(decode).as_deref() != Some(name)
    {
        return refuse(HEADER_MISMATCH, "Mcp-Name differs from the tool's name");
    }
    if version != CURRENT {
        let data = json!({"supported": [CURRENT], "requested": version});
        let message = "Unsupported protocol version";
        return Err(error(
            Some(id),
            400,
            UNSUPPORTED_VERSION,
            message,
            Some(data),
        ));
    }
    Ok(())
}

const ENCODED: (&str, &str) = ("=?base64?", "?=");

fn decode(value: &str) -> Option<String> {
    let Some(inner) = value
        .strip_prefix(ENCODED.0)
        .and_then(|v| v.strip_suffix(ENCODED.1))
    else {
        return Some(value.to_owned());
    };
    String::from_utf8(BASE64.decode(inner.as_bytes()).ok()?).ok()
}

fn encode(value: &str) -> String {
    let plain = value.bytes().all(|b| matches!(b, 0x20..=0x7e))
        && value.trim() == value
        && !value.starts_with(ENCODED.0);
    if plain {
        return value.to_owned();
    }
    let (start, end) = ENCODED;
    format!("{start}{}{end}", BASE64.encode(value.as_bytes()))
}

/// The headers that have to go with a message over HTTP. For `keel mcp`,
/// which gets it over a pipe, where there are none. Empty for the earlier
/// revisions.
pub fn headers_of(message: &Value) -> Vec<(&'static str, String)> {
    let params = &message["params"];
    let Some(version) = params["_meta"][VERSION_KEY].as_str() else {
        return Vec::new();
    };
    let method = message["method"].as_str().unwrap_or_default();
    let mut out = vec![
        (VERSION_HEADER, encode(version)),
        (METHOD_HEADER, encode(method)),
    ];
    if let Some(name) = params["name"].as_str() {
        out.push((NAME_HEADER, encode(name)));
    }
    out
}

/// An answer for a request that could not be passed on.
pub fn failure(id: &Value, message: &str) -> Value {
    error(Some(id), 200, -32603, message, None).body
}

#[cfg(test)]
mod tests {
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
}
