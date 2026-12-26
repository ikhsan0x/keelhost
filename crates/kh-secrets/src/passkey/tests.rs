//! Checked against the test vectors in the W3C recommendation (Web
//! Authentication Level 3, "Test Vectors"), copied into
//! `w3c_vectors.json` with each key re-encoded as SubjectPublicKeyInfo.

use super::*;

#[derive(Deserialize)]
struct Create {
    challenge: String,
    client_data_json: String,
    authenticator_data: String,
}

#[derive(Deserialize)]
struct Get {
    challenge: String,
    client_data_json: String,
    authenticator_data: String,
    signature: String,
}

#[derive(Deserialize)]
struct Vector {
    algorithm: i64,
    credential_id: String,
    public_key: String,
    create: Create,
    get: Get,
}

fn vector(name: &str) -> Vector {
    let all: serde_json::Value = serde_json::from_str(include_str!("w3c_vectors.json")).unwrap();
    serde_json::from_value(all[name].clone()).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn challenge(s: &str) -> Challenge {
    hex(s).try_into().unwrap()
}

fn example() -> RelyingParty {
    RelyingParty::from_origin("https://example.org").unwrap()
}

/// The vector's answers as bytes, so tests can damage them.
struct Case {
    create: (Vec<u8>, Vec<u8>, Vec<u8>, i64),
    get: (Vec<u8>, Vec<u8>, Vec<u8>),
    challenges: (Challenge, Challenge),
}

impl Case {
    fn new(v: &Vector) -> Self {
        Self {
            create: (
                v.create.client_data_json.clone().into_bytes(),
                hex(&v.create.authenticator_data),
                hex(&v.public_key),
                v.algorithm,
            ),
            get: (
                v.get.client_data_json.clone().into_bytes(),
                hex(&v.get.authenticator_data),
                hex(&v.get.signature),
            ),
            challenges: (challenge(&v.create.challenge), challenge(&v.get.challenge)),
        }
    }

    fn register(&self, rp: &RelyingParty) -> Result<Credential> {
        let (client, auth, key, algorithm) = &self.create;
        verify_registration(
            rp,
            &self.challenges.0,
            &Registration {
                client_data_json: client,
                authenticator_data: auth,
                public_key: key,
                algorithm: *algorithm,
            },
        )
    }

    fn sign_in(&self, rp: &RelyingParty, stored: &Credential) -> Result<Used> {
        let (client, auth, signature) = &self.get;
        verify_assertion(
            rp,
            &self.challenges.1,
            stored,
            &Assertion {
                client_data_json: client,
                authenticator_data: auth,
                signature,
            },
        )
    }
}

#[test]
fn accepts_the_w3c_es256_vector() {
    let v = vector("es256");
    let case = Case::new(&v);
    let stored = case.register(&example()).unwrap();
    assert_eq!(stored.id, hex(&v.credential_id));
    assert!(stored.backup_eligible && !stored.backed_up);
    let used = case.sign_in(&example(), &stored).unwrap();
    assert_eq!(
        used,
        Used {
            sign_count: 0,
            backed_up: false
        }
    );
    assert_eq!(
        claimed_challenge(v.get.client_data_json.as_bytes()).unwrap(),
        challenge(&v.get.challenge)
    );
}

#[test]
fn checks_signatures_of_every_algorithm() {
    for (name, algorithm) in [
        ("es256", Algorithm::Es256),
        ("ed25519", Algorithm::EdDsa),
        ("rs256", Algorithm::Rs256),
    ] {
        let v = vector(name);
        let key = hex(&v.public_key);
        let (client, auth, mut signature) = Case::new(&v).get;
        let signed = |signature: &[u8]| {
            verify_signature(
                algorithm,
                &key,
                &Assertion {
                    client_data_json: &client,
                    authenticator_data: &auth,
                    signature,
                },
            )
        };
        assert_eq!(signed(&signature), Ok(()), "{name}");
        let last = signature.len() - 1;
        signature[last] ^= 1;
        assert_eq!(
            signed(&signature),
            Err(PasskeyError::BadSignature),
            "{name}"
        );
        assert_eq!(signed(&[]), Err(PasskeyError::BadSignature), "{name}");
    }
}

#[test]
fn refuses_answers_without_user_verification() {
    // The W3C Ed25519 vector signs with user presence only.
    let v = vector("ed25519");
    let case = Case::new(&v);
    assert_eq!(
        case.register(&example()),
        Err(PasskeyError::UserNotVerified)
    );
    let stored = Credential {
        id: hex(&v.credential_id),
        public_key: hex(&v.public_key),
        algorithm: Algorithm::EdDsa,
        sign_count: 0,
        backup_eligible: false,
        backed_up: false,
    };
    assert_eq!(
        case.sign_in(&example(), &stored),
        Err(PasskeyError::UserNotVerified)
    );
}

#[test]
fn refuses_answers_from_a_framed_page() {
    let case = Case::new(&vector("es256_cross_origin"));
    assert_eq!(case.register(&example()), Err(PasskeyError::WrongOrigin));
}

#[test]
fn refuses_answers_for_another_address_or_request() {
    let mut case = Case::new(&vector("es256"));
    let stored = case.register(&example()).unwrap();
    for origin in [
        "https://example.org:8443",
        "https://evil.example",
        "https://www.example.org",
    ] {
        let rp = RelyingParty::from_origin(origin).unwrap();
        assert_eq!(case.register(&rp), Err(PasskeyError::WrongOrigin));
        assert_eq!(case.sign_in(&rp, &stored), Err(PasskeyError::WrongOrigin));
    }
    // A registration answer is not a sign-in, nor the other way round.
    let get = case.get.0.clone();
    case.get.0 = case.create.0.clone();
    assert_eq!(
        case.sign_in(&example(), &stored),
        Err(PasskeyError::Malformed)
    );
    case.get.0 = get;
    case.challenges.1[0] ^= 1;
    assert_eq!(
        case.sign_in(&example(), &stored),
        Err(PasskeyError::WrongChallenge)
    );
}

#[test]
fn refuses_damaged_answers() {
    let good = Case::new(&vector("es256"));
    let stored = good.register(&example()).unwrap();

    let mut case = Case::new(&vector("es256"));
    case.get.1[0] ^= 1;
    assert_eq!(
        case.sign_in(&example(), &stored),
        Err(PasskeyError::WrongOrigin),
        "another host name's hash"
    );
    let mut case = Case::new(&vector("es256"));
    case.get.1[36] = 9;
    assert_eq!(
        case.sign_in(&example(), &stored),
        Err(PasskeyError::BadSignature),
        "the counter is signed"
    );
    for len in [0, 31, 36] {
        let mut case = Case::new(&vector("es256"));
        case.get.1.truncate(len);
        assert_eq!(
            case.sign_in(&example(), &stored),
            Err(PasskeyError::Malformed)
        );
    }
    // The registration ends inside the credential id.
    let mut case = Case::new(&vector("es256"));
    case.create.1.truncate(37 + 18 + 10);
    assert_eq!(case.register(&example()), Err(PasskeyError::Malformed));

    // A key that is not the claimed algorithm, or not one at all.
    let mut case = Case::new(&vector("es256"));
    case.create.3 = Algorithm::EdDsa.cose();
    assert_eq!(case.register(&example()), Err(PasskeyError::UnsupportedKey));
    case.create.3 = -36;
    assert_eq!(case.register(&example()), Err(PasskeyError::UnsupportedKey));
    case.create.3 = Algorithm::Es256.cose();
    case.create.2 = b"not a key".to_vec();
    assert_eq!(case.register(&example()), Err(PasskeyError::UnsupportedKey));

    // Another passkey's key.
    let other = hex(&vector("es256_cross_origin").public_key);
    let stolen = Credential {
        public_key: other,
        ..stored.clone()
    };
    assert_eq!(
        good.sign_in(&example(), &stolen),
        Err(PasskeyError::BadSignature)
    );
    // A counter that does not move once the device started counting.
    let counted = Credential {
        sign_count: 5,
        ..stored
    };
    assert_eq!(
        good.sign_in(&example(), &counted),
        Err(PasskeyError::CounterWentBack)
    );
}

#[test]
fn knows_where_browsers_offer_passkeys() {
    let id = |o: &str| RelyingParty::from_origin(o).map(|rp| rp.id().to_owned());
    assert_eq!(id("http://localhost:8470").unwrap(), "localhost");
    assert_eq!(
        id("https://panel.example.com").unwrap(),
        "panel.example.com"
    );
    assert_eq!(
        id("https://Panel.Example.com:8443").unwrap(),
        "panel.example.com"
    );
    for none in [
        "http://127.0.0.1:8470",
        "https://127.0.0.1:8470",
        "https://203.0.113.7",
        "https://[::1]:8470",
        "https://[::1]",
        "http://panel.example.com",
        "http://localhost.example.com",
        "https://",
        "https://a..b",
        "https://host:",
        "https://host:80a",
        "https://user@host",
        "null",
        "",
    ] {
        assert_eq!(id(none), None, "{none}");
    }
}
