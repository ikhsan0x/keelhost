//! Passkeys through the API, with a software device in place of a browser.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use axum::http::StatusCode;
use data_encoding::BASE64URL_NOPAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Harness, PASSWORD, app_body};

/// User present, user verified.
const VERIFIED: u8 = 0x05;
const HAS_CREDENTIAL: u8 = 0x40;

fn b64(bytes: &[u8]) -> String {
    BASE64URL_NOPAD.encode(bytes)
}

/// One passkey on a device, plus the browser in front of it.
pub(crate) struct Device {
    key: EcdsaKeyPair,
    id: Vec<u8>,
    user_id: String,
    count: u32,
    /// Set by tests that play a device without a fingerprint or PIN.
    pub(crate) flags: u8,
}

impl Device {
    /// Answers `navigator.credentials.create()` at `origin`.
    pub(crate) fn create(options: &Value, origin: &str) -> (Self, Value) {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap();
        let id = Sha256::digest(key.public_key().as_ref()).to_vec();
        let mut auth = Sha256::digest(options["rp_id"].as_str().unwrap()).to_vec();
        auth.push(VERIFIED | HAS_CREDENTIAL);
        auth.extend([0, 0, 0, 1]);
        auth.extend([0; 16]);
        auth.extend([0, 32]);
        auth.extend(&id);
        let client = client_data("webauthn.create", options, origin);
        let body = json!({
            "name": "Laptop",
            "client_data_json": b64(client.as_bytes()),
            "authenticator_data": b64(&auth),
            "public_key": b64(AsDer::<aws_lc_rs::encoding::PublicKeyX509Der<'_>>::as_der(
                key.public_key()).unwrap().as_ref()),
            "algorithm": -7,
            "transports": ["internal"],
        });
        let device = Self {
            key,
            id,
            user_id: options["user_id"].as_str().unwrap().to_owned(),
            count: 1,
            flags: VERIFIED,
        };
        (device, body)
    }

    /// Answers `navigator.credentials.get()` at `origin`.
    pub(crate) fn sign(&mut self, options: &Value, origin: &str) -> Value {
        self.count += 1;
        let mut auth = Sha256::digest(options["rp_id"].as_str().unwrap()).to_vec();
        auth.push(self.flags);
        auth.extend(self.count.to_be_bytes());
        let client = client_data("webauthn.get", options, origin);
        let mut message = auth.clone();
        message.extend(Sha256::digest(&client));
        let signature = self.key.sign(&SystemRandom::new(), &message).unwrap();
        json!({
            "id": b64(&self.id),
            "client_data_json": b64(client.as_bytes()),
            "authenticator_data": b64(&auth),
            "signature": b64(signature.as_ref()),
            "user_handle": self.user_id,
        })
    }
}

fn client_data(kind: &str, options: &Value, origin: &str) -> String {
    let challenge = &options["challenge"];
    json!({"type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false})
        .to_string()
}

const ORIGIN: &str = super::ORIGIN;

impl Harness {
    pub(crate) async fn add_passkey(&mut self) -> Device {
        let r = self.call("POST", "/api/account/passkeys/begin", None).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        let (device, body) = Device::create(&r.body, ORIGIN);
        let r = self.call("POST", "/api/account/passkeys", Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
        device
    }

    async fn begin_login(&mut self) -> Value {
        let r = self.call("POST", "/api/auth/login/passkey", None).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body
    }

    async fn passkey_sign_in(&mut self, device: &mut Device) -> StatusCode {
        let options = self.begin_login().await;
        let answer = device.sign(&options, ORIGIN);
        self.sign_in(PASSWORD, "passkey", answer).await.status
    }
}

#[tokio::test]
async fn a_passkey_signs_in_and_confirms_actions() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let status = h.call("GET", "/api/setup", None).await.body;
    assert_eq!(status["passkeys"], false);
    let mut device = h.add_passkey().await;
    let status = h.call("GET", "/api/setup", None).await.body;
    assert_eq!(status["passkeys"], true);
    h.call("POST", "/api/auth/logout", None).await;

    let options = h.begin_login().await;
    assert_eq!(options["rp_id"], super::HOST);
    let answer = device.sign(&options, ORIGIN);
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["signed_in_with"], "passkey");
    assert_eq!(r.body["passkey_works_here"], true);

    // Ten minutes later a deploy asks for it again.
    h.call("POST", "/api/apps", Some(app_body())).await;
    h.advance(600);
    let r = h.call("POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.body["error"], "step_up_required");
    let options = h.call("POST", "/api/auth/step-up/passkey", None).await.body;
    assert_eq!(options["credentials"].as_array().unwrap().len(), 1);
    let answer = json!({"passkey": device.sign(&options, ORIGIN)});
    let r = h.call("POST", "/api/auth/step-up", Some(answer)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = h.status("POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r, StatusCode::ACCEPTED);

    let account = h.call("GET", "/api/account", None).await.body;
    let shown = &account["passkeys"][0];
    assert_eq!(shown["name"], "Laptop");
    assert_eq!(shown["works_here"], true);
    assert_eq!(shown["last_used_at"], h.now());

    // The authenticator still works, and so does the panel without the passkey.
    let id = shown["id"].as_i64().unwrap();
    let gone = format!("/api/account/passkeys/{id}");
    assert_eq!(
        h.status("DELETE", &gone, None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(h.status("DELETE", &gone, None).await, StatusCode::NOT_FOUND);
    assert_eq!(
        h.passkey_sign_in(&mut device).await,
        StatusCode::UNAUTHORIZED
    );
    let code = json!(h.code());
    assert_eq!(
        h.sign_in(PASSWORD, "code", code).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_passkey_answer_counts_once_for_one_purpose() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let mut device = h.add_passkey().await;
    let owner = h.cookie.clone();

    // Used up by a first sign-in.
    let options = h.begin_login().await;
    let answer = device.sign(&options, ORIGIN);
    let first = h.sign_in(PASSWORD, "passkey", answer.clone()).await;
    assert_eq!(first.status, StatusCode::OK);
    let again = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);

    // Used up by an attempt with a wrong password.
    let options = h.begin_login().await;
    let answer = device.sign(&options, ORIGIN);
    let wrong = h
        .sign_in("not the password", "passkey", answer.clone())
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Too late.
    let options = h.begin_login().await;
    let answer = device.sign(&options, ORIGIN);
    h.advance(5 * 60);
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // A sign-in answer is not a step-up, nor the other way round.
    let options = h.begin_login().await;
    let answer = device.sign(&options, ORIGIN);
    h.cookie = owner;
    let r = h
        .status(
            "POST",
            "/api/auth/step-up",
            Some(json!({"passkey": answer})),
        )
        .await;
    assert_eq!(r, StatusCode::UNAUTHORIZED);
    let options = h.call("POST", "/api/auth/step-up/passkey", None).await.body;
    let answer = device.sign(&options, ORIGIN);
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let audit = h.store.recent_audit(40).unwrap();
    let refused = audit.iter().filter(|e| e.action == "auth.passkey_refused");
    assert_eq!(refused.count(), 5);
}

#[tokio::test]
async fn a_passkey_answer_from_elsewhere_is_refused() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let mut device = h.add_passkey().await;

    // A phishing page that passes the panel's challenge on.
    let options = h.begin_login().await;
    let answer = device.sign(&options, "https://panel.example.evil");
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let mut options = h.begin_login().await;
    options["rp_id"] = json!("panel.example.evil");
    let answer = device.sign(&options, ORIGIN);
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // The same panel through the tunnel: another host name, another passkey.
    h.host = "localhost:8470";
    let options = h.begin_login().await;
    assert_eq!(options["rp_id"], "localhost");
    let answer = device.sign(&options, "http://localhost:8470");
    let r = h.sign_in(PASSWORD, "passkey", answer).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    h.host = super::HOST;

    // A device that did not check who is holding it.
    device.flags = 0x01;
    assert_eq!(
        h.passkey_sign_in(&mut device).await,
        StatusCode::UNAUTHORIZED
    );
    device.flags = VERIFIED;
    h.advance(3600);
    assert_eq!(h.passkey_sign_in(&mut device).await, StatusCode::OK);
}

#[tokio::test]
async fn login_says_nothing_about_passkeys_or_the_password() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let before = h.begin_login().await;
    h.setup().await;
    h.add_passkey().await;
    h.cookie = None;
    let after = h.begin_login().await;
    assert_eq!(after["credentials"], json!([]));
    assert_eq!(before["credentials"], after["credentials"]);

    // Without a second factor the password is not even looked at.
    for body in [
        json!({"username": "kevin", "password": PASSWORD}),
        json!({"username": "kevin", "password": "wrong password!"}),
        json!({"username": "nobody", "password": PASSWORD}),
    ] {
        let r = h.call("POST", "/api/auth/login", Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body["message"], "send either a code or a passkey answer");
    }
}

#[tokio::test]
async fn adding_a_passkey_is_tied_to_the_confirmed_session() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let begin = "/api/account/passkeys/begin";
    let finish = "/api/account/passkeys";
    h.advance(600);
    let r = h.call("POST", begin, None).await;
    assert_eq!(r.body["error"], "step_up_required");

    let code = json!({"code": h.code()});
    h.call("POST", "/api/auth/step-up", Some(code)).await;
    let options = h.call("POST", begin, None).await.body;
    let (_, body) = Device::create(&options, ORIGIN);
    let owner = h.cookie.clone();

    // Another session cannot finish what this one started.
    let code = json!(h.code());
    h.sign_in(PASSWORD, "code", code).await;
    let r = h.status("POST", finish, Some(body.clone())).await;
    assert_eq!(r, StatusCode::BAD_REQUEST);
    h.cookie = owner;
    let r = h.status("POST", finish, Some(body)).await;
    assert_eq!(r, StatusCode::BAD_REQUEST, "the challenge was spent");

    let options = h.call("POST", begin, None).await.body;
    let (_, mut body) = Device::create(&options, ORIGIN);
    body["name"] = json!("  ");
    let r = h.status("POST", finish, Some(body.clone())).await;
    assert_eq!(r, StatusCode::BAD_REQUEST);
    body["name"] = json!("Phone");
    let r = h.status("POST", finish, Some(body)).await;
    assert_eq!(r, StatusCode::CREATED);
    // The browser is told which devices already have one.
    let options = h.call("POST", begin, None).await.body;
    assert_eq!(options["exclude"].as_array().unwrap().len(), 1);

    // Browsers have no passkeys for an IP address.
    h.host = "127.0.0.1:8470";
    let r = h.call("POST", begin, None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    assert!(r.body["message"].as_str().unwrap().contains("localhost"));
}
