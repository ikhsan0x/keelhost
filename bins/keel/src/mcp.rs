//! `keel mcp`: lets an AI on the owner's computer use this server's panel
//! (ADR-0036).
//!
//! The AI app starts it over SSH and talks to it through a pipe, one JSON
//! message a line. Each line is passed on to the panel's MCP endpoint on
//! this server together with the API token, and the answer is passed back.
//! Everything that decides anything is in the panel. This program knows the
//! token, the client does not.
//!
//! Needs no root: it reads one file of the user who runs it.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use kh_mcp::protocol::{failure, headers_of};
use kh_secrets::token::API_TOKEN_PREFIX;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde_json::Value;
use zeroize::Zeroizing;

const DEFAULT_LISTEN: &str = "127.0.0.1:8470";
/// Reading a log waits for Docker; everything else is quick.
const TIMEOUT: Duration = Duration::from_secs(60);
const DAY: i64 = 24 * 60 * 60;

/// Where the panel listens. Never another machine: the token would travel
/// there without encryption.
fn panel_address() -> anyhow::Result<SocketAddr> {
    let listen = std::env::var("KEELHOST_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.to_owned());
    let listen: SocketAddr = listen
        .parse()
        .context("KEELHOST_LISTEN must be an ip:port")?;
    ensure!(
        listen.ip().is_loopback(),
        "KEELHOST_LISTEN must be an address of this machine such as {DEFAULT_LISTEN}"
    );
    Ok(listen)
}

fn token_file() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("KEELHOST_MCP_TOKEN_FILE") {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config/keelhost/mcp-token"))
}

/// Checks what a person pasted or a file holds.
fn checked(raw: &str) -> anyhow::Result<Zeroizing<String>> {
    let token = raw.trim();
    ensure!(
        token.starts_with(API_TOKEN_PREFIX) && token.bytes().all(|b| b.is_ascii_graphic()),
        "that is not an API token; one begins with {API_TOKEN_PREFIX}"
    );
    Ok(Zeroizing::new(token.to_owned()))
}

fn load(path: &Path) -> anyhow::Result<Zeroizing<String>> {
    let mut file = std::fs::File::open(path).with_context(|| {
        format!(
            "reading {}. Make an API token in the panel under Settings, then run `keel mcp token` here",
            path.display()
        )
    })?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0,
        "other users can read {0}; run: chmod 600 {0}",
        path.display()
    );
    let mut raw = Zeroizing::new(String::new());
    file.read_to_string(&mut raw)
        .with_context(|| format!("reading {}", path.display()))?;
    checked(&raw)
}

/// Replaces the file in one step, so that it is never half written or
/// readable by others.
fn save(path: &Path, token: &str) -> anyhow::Result<()> {
    let dir = path.parent().context("the token file has no directory")?;
    if !dir.as_os_str().is_empty() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    let new = path.with_extension(format!("new-{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut f| {
            writeln!(f, "{token}")?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&new, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written.with_context(|| format!("writing {}", path.display()))
}

/// The panel on this server, asked with one token.
struct Panel {
    client: reqwest::Client,
    address: SocketAddr,
    token: HeaderValue,
}

impl Panel {
    fn new(address: SocketAddr, token: &str) -> anyhow::Result<Self> {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))?;
        value.set_sensitive(true);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .context("preparing the connection to the panel")?;
        Ok(Self {
            client,
            address,
            token: value,
        })
    }

    fn unreachable(&self) -> String {
        format!(
            "the Keelhost panel does not answer on {}; check it with `systemctl status keelhost`",
            self.address
        )
    }

    /// What the panel says about the token itself.
    async fn describe_token(&self) -> anyhow::Result<Value> {
        let answer = self
            .client
            .get(format!("http://{}/api/token", self.address))
            .header(AUTHORIZATION, self.token.clone())
            .send()
            .await
            .map_err(|_| anyhow::anyhow!(self.unreachable()))?;
        let status = answer.status();
        let body: Value = answer.json().await.unwrap_or_default();
        ensure!(
            status.is_success(),
            "the panel refused it: {}",
            body["message"].as_str().unwrap_or(status.as_str())
        );
        Ok(body)
    }

    /// Passes one line on. `None` when there is nothing to answer.
    async fn pass_on(&self, line: &str) -> Option<String> {
        // The panel says what is wrong with a line that is not JSON.
        let message: Value = serde_json::from_str(line).unwrap_or_default();
        let id = message.get("id");
        if message.is_object() && id.is_none() {
            // `initialized` and `cancelled`: calls are short and end by
            // themselves.
            return None;
        }
        let mut request = self
            .client
            .post(format!("http://{}/api/mcp", self.address))
            .header(AUTHORIZATION, self.token.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(line.to_owned());
        for (name, value) in headers_of(&message) {
            request = request.header(name, value);
        }
        let why = match request.send().await {
            Err(e) if e.is_timeout() => "the panel took too long".to_owned(),
            Err(_) => self.unreachable(),
            Ok(answer) => {
                let status = answer.status();
                let body: Value = answer.json().await.unwrap_or_default();
                if body.get("jsonrpc").is_some() {
                    return Some(body.to_string());
                }
                refusal(status, &body)
            }
        };
        Some(failure(id.unwrap_or(&Value::Null), &why).to_string())
    }
}

/// An answer that did not come from the MCP endpoint itself.
fn refusal(status: StatusCode, body: &Value) -> String {
    let message = body["message"].as_str().unwrap_or(status.as_str());
    match status {
        StatusCode::UNAUTHORIZED => format!(
            "{message}. The owner can make a new one in the panel under Settings and store it with `keel mcp token` on the server"
        ),
        StatusCode::NOT_FOUND => "this version of the panel has no MCP endpoint".into(),
        _ => format!("the panel answered: {message}"),
    }
}

/// Runs until the client closes the pipe.
async fn serve(panel: &Panel, input: impl BufRead, mut output: impl Write) -> anyhow::Result<()> {
    for line in input.lines() {
        let line = line.context("reading from the client")?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = panel.pass_on(&line).await {
            writeln!(output, "{answer}")
                .and_then(|()| output.flush())
                .context("answering the client")?;
        }
    }
    Ok(())
}

/// Reads a line without showing it, when a person types it.
fn ask_for_token() -> anyhow::Result<Zeroizing<String>> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    let stdin = std::io::stdin();
    let mut raw = Zeroizing::new(String::new());
    if !stdin.is_terminal() {
        stdin.lock().read_line(&mut raw)?;
        return checked(&raw);
    }
    eprint!("Paste the API token (it is not shown): ");
    let before = tcgetattr(&stdin)?;
    let mut quiet = before.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&stdin, OptionalActions::Now, &quiet)?;
    let read = stdin.lock().read_line(&mut raw);
    tcsetattr(&stdin, OptionalActions::Now, &before)?;
    eprintln!();
    read?;
    checked(&raw)
}

fn list(value: &Value) -> String {
    let names: Vec<&str> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    names.join(", ")
}

/// What the stored token allows, for the person who stored it.
fn summary(token: &Value, now: i64) -> String {
    let apps = match &token["apps"] {
        Value::Null => "every app".to_owned(),
        apps => list(apps),
    };
    let left = token["expires_at"].as_i64().unwrap_or(now) - now;
    let days = (left.max(0) + DAY - 1) / DAY;
    let mut out = format!(
        "Stored the token {:?}: {} on {apps}, for {days} more days.",
        token["name"].as_str().unwrap_or_default(),
        list(&token["rights"]),
    );
    let unused: Vec<&str> = ["configure", "data"]
        .into_iter()
        .filter(|r| {
            token["rights"]
                .as_array()
                .is_some_and(|l| l.iter().any(|x| x == r))
        })
        .collect();
    if !unused.is_empty() {
        out.push_str(&format!(
            "\nAn AI does not need {}: no tool uses it. Better make a token without.",
            unused.join(" and ")
        ));
    }
    out
}

/// `keel mcp token`
async fn store_token() -> anyhow::Result<()> {
    let (address, path) = (panel_address()?, token_file()?);
    let token = ask_for_token()?;
    let info = Panel::new(address, &token)?.describe_token().await?;
    save(&path, &token)?;
    eprintln!("{}", summary(&info, kh_store::now()));
    eprintln!(
        "It is in {}, which only you can read.\n\n\
         Now connect Claude Code on your own computer (docs/runbooks/mcp.md has Claude Desktop):\n  \
         claude mcp add --scope user keelhost -- ssh -T YOU@THIS-SERVER keel mcp",
        path.display()
    );
    Ok(())
}

pub(crate) async fn run(words: &[&str]) -> anyhow::Result<()> {
    if words == ["token"] {
        return store_token().await;
    }
    let token = load(&token_file()?)?;
    let panel = Panel::new(panel_address()?, &token)?;
    if std::io::stdin().is_terminal() {
        eprintln!(
            "keel mcp waits for an AI app, which starts it over SSH. Press Ctrl-D to end it."
        );
    }
    serve(&panel, std::io::stdin().lock(), std::io::stdout().lock()).await
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{bearer_token, body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const TOKEN: &str = "keelhost_abcdefgh";

    async fn talk(server: &MockServer, input: &str) -> Vec<Value> {
        let panel = Panel::new(*server.address(), TOKEN).unwrap();
        let mut out = Vec::new();
        serve(&panel, input.as_bytes(), &mut out).await.unwrap();
        let out = String::from_utf8(out).unwrap();
        out.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn block_on(f: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        runtime.unwrap().block_on(f);
    }

    #[test]
    fn lines_go_to_the_panel_and_back() {
        block_on(async {
            let server = MockServer::start().await;
            let call = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
                "name": "get_app", "arguments": {"app": "blog"},
                "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}});
            Mock::given(method("POST"))
                .and(path("/api/mcp"))
                .and(bearer_token(TOKEN))
                .and(header("mcp-protocol-version", "2026-07-28"))
                .and(header("mcp-method", "tools/call"))
                .and(header("mcp-name", "get_app"))
                .and(body_json(&call))
                .respond_with(ResponseTemplate::new(400).set_body_string(
                    "{\"jsonrpc\": \"2.0\",\n \"id\": 5,\n \"result\": {\"text\": \"a\\nb\"}}",
                ))
                .expect(1)
                .mount(&server)
                .await;
            let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
            let out = talk(&server, &format!("{ready}\n\n{call}\n")).await;
            assert_eq!(
                out,
                [json!({"jsonrpc": "2.0", "id": 5, "result": {"text": "a\nb"}})]
            );
        });
    }

    #[test]
    fn the_client_learns_why_it_does_not_work() {
        block_on(async {
            let ping = "{\"jsonrpc\":\"2.0\",\"id\":\"p\",\"method\":\"ping\"}\n";
            for (status, expected) in [
                (401, "keel mcp token"),
                (404, "no MCP endpoint"),
                (500, "oops"),
            ] {
                let server = MockServer::start().await;
                let body = json!({"error": "x", "message": "oops"});
                Mock::given(method("POST"))
                    .respond_with(ResponseTemplate::new(status).set_body_json(body))
                    .mount(&server)
                    .await;
                let out = talk(&server, ping).await;
                assert_eq!(out[0]["id"], "p");
                let why = out[0]["error"]["message"].as_str().unwrap();
                assert!(why.contains(expected), "{why}");
            }
            // Nobody listens on this port.
            let panel = Panel::new("127.0.0.1:9".parse().unwrap(), TOKEN).unwrap();
            let answer = panel.pass_on(ping.trim()).await.unwrap();
            assert!(
                answer.contains("does not answer on 127.0.0.1:9"),
                "{answer}"
            );
            assert!(!answer.contains(TOKEN));
        });
    }

    #[test]
    fn the_token_stays_with_its_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/mcp-token");
        assert!(
            load(&path)
                .unwrap_err()
                .to_string()
                .contains("keel mcp token")
        );
        save(&path, TOKEN).unwrap();
        save(&path, "keelhost_second").unwrap();
        assert_eq!(load(&path).unwrap().as_str(), "keelhost_second");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().mode() & 0o777;
        assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load(&path).unwrap_err().to_string().contains("chmod 600"));
        assert!(checked("hunter2").is_err() && checked("keelhost_a b").is_err());
        assert_eq!(checked(" keelhost_a\n").unwrap().as_str(), "keelhost_a");
    }

    #[test]
    fn the_owner_sees_what_was_stored() {
        let token = json!({"name": "claude", "rights": ["read", "configure"], "apps": ["blog"],
            "expires_at": 990 + 3 * DAY});
        let text = summary(&token, 1000);
        assert!(
            text.contains("\"claude\": read, configure on blog, for 3 more days"),
            "{text}"
        );
        assert!(text.contains("does not need configure:"));
        let token = json!({"name": "claude", "rights": ["read"], "apps": null, "expires_at": 0});
        assert!(summary(&token, 1000).ends_with("read on every app, for 0 more days."));
    }
}
