//! Managing the account from the panel, and `keel recover`.

use axum::http::StatusCode;
use kh_secrets::Token;
use serde_json::json;

use super::{Harness, PASSWORD};

const NEW_PASSWORD: &str = "a different long password";

impl Harness {
    /// A second browser, signed in with a code. Returns its cookie and
    /// goes back to the first.
    async fn other_browser(&mut self) -> Option<String> {
        let mine = self.cookie.clone();
        let code = json!(self.code());
        let r = self.sign_in(PASSWORD, "code", code).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        std::mem::replace(&mut self.cookie, mine)
    }

    async fn signed_in(&mut self, cookie: &Option<String>) -> bool {
        let mine = std::mem::replace(&mut self.cookie, cookie.clone());
        let status = self.status("GET", "/api/auth/me", None).await;
        self.cookie = mine;
        status == StatusCode::OK
    }
}

#[tokio::test]
async fn changing_the_account_needs_a_fresh_second_factor() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    h.advance(600);
    let passwords = json!({"current_password": PASSWORD, "new_password": NEW_PASSWORD});
    for (method, path, body) in [
        ("PUT", "/api/account/password", Some(passwords)),
        ("POST", "/api/account/authenticator", None),
        ("POST", "/api/account/recovery-codes", None),
        ("POST", "/api/account/passkeys/begin", None),
        ("DELETE", "/api/account/passkeys/1", None),
    ] {
        let r = h.call(method, path, body).await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {path}");
    }
    h.cookie = None;
    for (method, path) in [
        ("GET", "/api/account"),
        ("POST", "/api/account/authenticator"),
        ("DELETE", "/api/account/sessions"),
        ("POST", "/api/auth/step-up/passkey"),
    ] {
        let r = h.status(method, path, None).await;
        assert_eq!(r, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}

#[tokio::test]
async fn a_new_authenticator_replaces_the_old_one() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let other = h.other_browser().await;
    let url = "/api/account/authenticator";
    let r = h.call("POST", url, None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let old = h.totp.clone();

    // Nothing changes until a code from the new one arrives.
    let code = json!({"code": h.code()});
    let r = h.status("PUT", url, Some(code)).await;
    assert_eq!(r, StatusCode::BAD_REQUEST);
    assert!(h.signed_in(&other).await);

    let enrollment = begin(&mut h, url).await;
    h.enroll(&enrollment);
    let code = json!({"code": h.code()});
    let mine = std::mem::replace(&mut h.cookie, other.clone());
    let r = h.status("PUT", url, Some(code)).await;
    assert_eq!(
        r,
        StatusCode::BAD_REQUEST,
        "another session cannot finish it"
    );
    h.cookie = mine;
    let code = json!({"code": h.code()});
    let r = h.status("PUT", url, Some(code)).await;
    assert_eq!(r, StatusCode::NO_CONTENT);
    assert!(!h.signed_in(&other).await);
    let mine = h.cookie.clone();
    assert!(h.signed_in(&mine).await);

    let new = std::mem::replace(&mut h.totp, old);
    let code = json!(h.code());
    let r = h.sign_in(PASSWORD, "code", code).await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "the old one still works"
    );
    h.totp = new;
    let code = json!(h.code());
    let r = h.sign_in(PASSWORD, "code", code).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

async fn begin(h: &mut Harness, url: &str) -> serde_json::Value {
    h.call("POST", url, None).await.body
}

#[tokio::test]
async fn an_unconfirmed_authenticator_expires() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let url = "/api/account/authenticator";
    let enrollment = begin(&mut h, url).await;
    h.enroll(&enrollment);
    h.advance(600);
    let code = json!({"code": h.code()});
    let r = h.call("PUT", url, Some(code)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body["message"]
            .as_str()
            .unwrap()
            .starts_with("start again")
    );
}

#[tokio::test]
async fn new_recovery_codes_replace_the_old_ones() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let old = h.setup().await;
    let r = h.call("POST", "/api/account/recovery-codes", None).await;
    let new = r.body["recovery_codes"].as_array().unwrap().clone();
    assert_eq!(new.len(), 10);
    let r = h.sign_in(PASSWORD, "code", json!(old[1])).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = h.sign_in(PASSWORD, "code", new[0].clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["signed_in_with"], "recovery_code");
    assert_eq!(r.body["recovery_codes_left"], 9);

    // Enough to replace a lost authenticator, but not to confirm actions.
    let r = h.status("POST", "/api/account/authenticator", None).await;
    assert_eq!(r, StatusCode::OK);
    let code = json!({"code": new[1]});
    let r = h.status("POST", "/api/auth/step-up", Some(code)).await;
    assert_eq!(r, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_new_password_ends_the_other_sessions() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let other = h.other_browser().await;
    let url = "/api/account/password";
    let change = |old: &str, new: &str| Some(json!({"current_password": old, "new_password": new}));
    for (old, new) in [
        (PASSWORD, "short"),
        (PASSWORD, PASSWORD),
        ("not the password", NEW_PASSWORD),
    ] {
        let r = h.status("PUT", url, change(old, new)).await;
        assert_eq!(r, StatusCode::BAD_REQUEST, "{old} -> {new}");
    }
    assert!(h.signed_in(&other).await);
    let r = h.status("PUT", url, change(PASSWORD, NEW_PASSWORD)).await;
    assert_eq!(r, StatusCode::NO_CONTENT);
    assert!(!h.signed_in(&other).await);
    let mine = h.cookie.clone();
    assert!(h.signed_in(&mine).await);

    let code = json!(h.code());
    let r = h.sign_in(PASSWORD, "code", code).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let code = json!(h.code());
    let r = h.sign_in(NEW_PASSWORD, "code", code).await;
    assert_eq!(r.status, StatusCode::OK);

    // A stolen session cannot try passwords without end.
    for _ in 0..5 {
        h.status("PUT", url, change("not the password", PASSWORD))
            .await;
    }
    let r = h.status("PUT", url, change(NEW_PASSWORD, PASSWORD)).await;
    assert_eq!(r, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn sessions_can_be_seen_and_ended() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let second = h.other_browser().await;
    let third = h.other_browser().await;
    let account = h.call("GET", "/api/account", None).await.body;
    let sessions = account["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3);
    let current: Vec<_> = sessions.iter().filter(|s| s["current"] == true).collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["browser"], "Unknown browser");
    // Nothing here helps to take a session over.
    let text = account.to_string();
    for cookie in [&h.cookie, &second, &third] {
        let token = cookie.as_ref().unwrap();
        assert!(!text.contains(token.as_str()));
        assert!(!text.contains(&kh_secrets::token::hash_token(token)));
    }

    h.advance(600);
    let newest = sessions[0]["id"].as_str().unwrap();
    let url = format!("/api/account/sessions/{newest}");
    assert_eq!(h.status("DELETE", &url, None).await, StatusCode::NO_CONTENT);
    assert_eq!(h.status("DELETE", &url, None).await, StatusCode::NOT_FOUND);
    assert!(!h.signed_in(&third).await);
    assert!(h.signed_in(&second).await);
    let r = h.call("DELETE", "/api/account/sessions", None).await;
    assert_eq!(r.body["ended"], 1);
    assert!(!h.signed_in(&second).await);
}

#[tokio::test]
async fn keel_recover_replaces_every_way_in() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let old_codes = h.setup().await;
    h.add_passkey().await;
    let old = h.cookie.clone();
    for _ in 0..5 {
        h.sign_in("wrong password!", "code", json!("000000")).await;
    }
    let token = Token::generate().unwrap();
    h.store
        .create_recovery_token(&token.hash(), h.now() + 1800)
        .unwrap();
    assert!(!h.signed_in(&old).await, "signed out at once");

    // A recovery token is no setup token, and guesses get nowhere.
    let begin = "/api/recover/begin";
    let setup = json!({"token": token.expose(), "username": "eve"});
    let r = h.status("POST", "/api/setup/begin", Some(setup)).await;
    assert_eq!(r, StatusCode::CONFLICT);
    let r = h.status("POST", begin, Some(json!({"token": "x"}))).await;
    assert_eq!(r, StatusCode::FORBIDDEN);

    let given = json!({"token": token.expose()});
    let r = h.call("POST", begin, Some(given.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["username"], "kevin");
    h.enroll(&r.body["enrollment"]);
    let mut done = json!({"token": token.expose(), "password": NEW_PASSWORD, "code": "000000"});
    let complete = "/api/recover/complete";
    let r = h.status("POST", complete, Some(done.clone())).await;
    assert_eq!(r, StatusCode::BAD_REQUEST);
    done["code"] = json!(h.code());
    let r = h.call("POST", complete, Some(done.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["recovery_codes"].as_array().unwrap().len(), 10);

    let account = h.call("GET", "/api/account", None).await.body;
    assert_eq!(account["passkeys"], json!([]));
    assert_eq!(account["sessions"].as_array().unwrap().len(), 1);
    done["code"] = json!(h.code());
    let r = h.status("POST", complete, Some(done)).await;
    assert_eq!(r, StatusCode::FORBIDDEN, "the token works once");

    let r = h.sign_in(PASSWORD, "code", json!(old_codes[0])).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // The lock from the failed attempts is gone too.
    let code = json!(h.code());
    let r = h.sign_in(NEW_PASSWORD, "code", code).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test]
async fn an_expired_recovery_token_changes_nothing() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let token = Token::generate().unwrap();
    h.store
        .create_recovery_token(&token.hash(), h.now() + 1800)
        .unwrap();
    h.advance(1800);
    let given = json!({"token": token.expose()});
    let r = h.status("POST", "/api/recover/begin", Some(given)).await;
    assert_eq!(r, StatusCode::FORBIDDEN);
    let code = json!(h.code());
    let r = h.sign_in(PASSWORD, "code", code).await;
    assert_eq!(r.status, StatusCode::OK);
}
