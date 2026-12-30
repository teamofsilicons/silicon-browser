// Signing in with a stand-in for Accounts which takes each token once, and remembers what it was asked.

use super::*;
use super::copies_contract::wait_until;
use crate::account_changes::AccountChanges;
use crate::auth::AccountsIdentityProvider;
use ed25519_dalek::{Signer as _, SigningKey};
use std::sync::atomic::{AtomicBool, Ordering};

const ISSUER: &str = "https://accounts.example";
const ACCOUNT: &str = "0080c488-a9e9-4c22-aa91-1c7a639f1d7b";

/// What Accounts does with a token follows from the end of its name.
#[derive(Clone, Default)]
struct Accounts {
    asked: Arc<StdMutex<Vec<String>>>,
    /// Lets one answer about a token ending in `slow` go.
    go: Arc<Notify>,
    /// Whether those tokens are refused in the end.
    refuse_slow: Arc<AtomicBool>,
    /// The access tokens it was asked about, by name.
    inspected: Arc<StdMutex<Vec<String>>>,
    /// The names of tokens whose sign-in has ended.
    ended: Arc<StdMutex<HashSet<String>>>,
    /// Answers nothing but errors.
    broken: Arc<AtomicBool>,
    /// Whether it tells about sign-outs, and to whom.
    feed: Arc<AtomicBool>,
    listening: Arc<StdMutex<Vec<tokio::sync::mpsc::UnboundedSender<String>>>>,
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// An access token as Accounts makes it, with a name.
fn token_from(issuer: &str, name: &str) -> String {
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = json!({"iss": issuer, "sub": ACCOUNT, "aud": "browser", "exp": Utc::now().timestamp() + 900,
        "kind": "carbon", "id": "c:ada", "mid": format!("browser:{ACCOUNT}"), "fid": "f", "jti": name});
    let text = format!("{}.{}", part(json!({"alg": "EdDSA", "typ": "JWT", "kid": "test"})), part(claims));
    let signature = URL_SAFE_NO_PAD.encode(key().sign(text.as_bytes()).to_bytes());
    format!("{text}.{signature}")
}

fn token(name: &str) -> String {
    token_from(ISSUER, name)
}

/// The name of a token, or its last part when it has none.
fn name_of(token: &str) -> String {
    let claims = token.split('.').nth(1).and_then(|part| URL_SAFE_NO_PAD.decode(part).ok());
    let name = claims.and_then(|claims| serde_json::from_slice::<Value>(&claims).ok()?["jti"].as_str().map(str::to_owned));
    name.unwrap_or_else(|| token.rsplit('.').next().unwrap().to_owned())
}

impl Accounts {
    async fn start(&self) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let accounts = self.clone();
        let app = Router::new().fallback(move |uri: axum::http::Uri, body: String| {
            let accounts = accounts.clone();
            async move {
                match uri.path() {
                    "/v1/events/stream" => accounts.stream(),
                    "/v1/events/ack" => StatusCode::NO_CONTENT.into_response(),
                    path => accounts.answer(path, &body).await.into_response(),
                }
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        address
    }

    fn stream(&self) -> Response {
        if !self.feed.load(Ordering::SeqCst) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        tell.send("event: reset\ndata: {}\nid: 1\n\nevent: ready\ndata: {}\n\n".to_owned()).unwrap();
        self.listening.lock().unwrap().push(tell);
        let frames = futures_util::stream::unfold(told, |mut told| async move {
            told.recv().await.map(|frame| (Ok::<_, std::convert::Infallible>(frame), told))
        });
        ([(CONTENT_TYPE, "text/event-stream")], Body::from_stream(frames)).into_response()
    }

    /// Ends the sign-in, and says so to everybody who listens.
    fn sign_out(&self, name: &str) {
        self.ended.lock().unwrap().insert(name.to_owned());
        for listener in self.listening.lock().unwrap().iter() {
            let event = json!({"account_uuid": ACCOUNT});
            let _ = listener.send(format!("event: signed_out\ndata: {event}\nid: 2\n\n"));
        }
    }

    async fn answer(&self, path: &str, body: &str) -> (StatusCode, String) {
        if self.broken.load(Ordering::SeqCst) {
            return (StatusCode::BAD_GATEWAY, "{}".into());
        }
        let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        let member = format!("browser:{ACCOUNT}");
        let answer = match path {
            "/.well-known/openid-configuration" => {
                json!({"issuer": ISSUER, "authorization_endpoint": format!("{ISSUER}/authorize"),
                    "token_endpoint": format!("{ISSUER}/v1/oauth/token"), "jwks_uri": format!("{ISSUER}/keys"),
                    "userinfo_endpoint": format!("{ISSUER}/v1/oauth/userinfo"),
                    "revocation_endpoint": format!("{ISSUER}/v1/oauth/revoke"),
                    "introspection_endpoint": format!("{ISSUER}/v1/oauth/introspect")})
            }
            "/.well-known/jwks.json" => {
                let public = URL_SAFE_NO_PAD.encode(key().verifying_key().to_bytes());
                json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "test", "x": public}]})
            }
            "/v1/oauth/introspect" => {
                let name = name_of(&form["token"]);
                self.inspected.lock().unwrap().push(name.clone());
                if name == "slow" {
                    self.go.notified().await;
                }
                if name == "ended" || self.ended.lock().unwrap().contains(&name) {
                    return (StatusCode::OK, json!({"active": false}).to_string());
                }
                json!({"active": true, "iss": ISSUER, "sub": ACCOUNT, "aud": "browser", "client_id": "browser",
                    "exp": Utc::now().timestamp() + 900, "kind": "carbon", "id": "c:ada", "membership_id": member,
                    "token_type": "access_token", "scope": "profile"})
            }
            "/v1/oauth/token" => {
                let token = ["slt", "refresh_token", "code"].iter().find_map(|name| form.get(*name)).unwrap().clone();
                let again = {
                    let mut asked = self.asked.lock().unwrap();
                    asked.push(token.clone());
                    asked.iter().filter(|one| **one == token).count() > 1
                };
                let refused = |error: &str| json!({"error": error, "error_description": "why"}).to_string();
                match token.rsplit('_').next().unwrap() {
                    _ if again => return (StatusCode::BAD_REQUEST, refused("invalid_grant")),
                    "slow" => {
                        self.go.notified().await;
                        if self.refuse_slow.load(Ordering::SeqCst) {
                            return (StatusCode::BAD_REQUEST, refused("invalid_grant"));
                        }
                    }
                    "good" | "ended" => {}
                    "lost" => return (StatusCode::BAD_GATEWAY, "the answer got lost".into()),
                    "unreadable" => return (StatusCode::OK, "half an ans".into()),
                    "busy" => return (StatusCode::TOO_MANY_REQUESTS, refused("rate_limited")),
                    "secret" => return (StatusCode::UNAUTHORIZED, refused("invalid_client")),
                    "request" => return (StatusCode::BAD_REQUEST, refused("invalid_request")),
                    _ => return (StatusCode::BAD_REQUEST, refused("invalid_grant")),
                }
                let end = if token.ends_with("_ended") { "ended" } else { "signature" };
                json!({"access_token": format!("header.payload.{end}"), "refresh_token": "sar_new", "token_type": "Bearer",
                    "expires_in": 900, "membership_id": member, "scope": "profile",
                    "account": {"uuid": ACCOUNT, "membership_id": member, "kind": "carbon", "id": "c:ada"}})
            }
            _ => return (StatusCode::NOT_FOUND, "{}".into()),
        };
        (StatusCode::OK, answer.to_string())
    }

    fn times_asked(&self, token: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|one| *one == token).count()
    }

    fn times_inspected(&self, token: &str) -> usize {
        self.inspected.lock().unwrap().iter().filter(|one| *one == token).count()
    }
}

/// The server as people reach it, with the real way to Accounts.
async fn copy(store: Store, accounts: &str) -> (Router, AppState) {
    copy_with(store, accounts, Arc::default()).await
}

async fn copy_with(store: Store, accounts: &str, changes: Arc<AccountChanges>) -> (Router, AppState) {
    let identity = AccountsIdentityProvider::connect(accounts, "browser".into(), "sa_app_test".into())
        .await
        .unwrap()
        .with_account_changes(changes);
    let browser = Arc::new(FakeBrowser::default());
    let state =
        AppState::new("https://browser.example", store, SecretBox::new(&[7; 32]), Arc::new(identity), browser, None)
            .unwrap();
    (router(state.clone()), state)
}

async fn sign_in(app: &Router, token: &str) -> (StatusCode, String) {
    let (path, field) = match &token[..4] {
        "slt_" => ("/api/v1/auth/exchange", "short_lived_token"),
        _ => ("/api/v1/auth/refresh", "refresh_token"),
    };
    let (status, _, body) = request(app, "POST", path, None, Some(json!({ field: token }))).await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    (status, body["error"]["code"].as_str().unwrap_or_default().to_owned())
}

async fn places(store: &Store) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM accounts_token_operations").fetch_one(store.pool()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tokens_which_accounts_refuses_leave_nothing_behind() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let (app, _) = copy(store.clone(), &accounts.start().await).await;
    for batch in 0..10 {
        let tries = (0..20).map(|number| {
            let token = format!("{}{batch}_{number}_unknown", if number % 2 == 0 { "slt_" } else { "sar_" });
            let app = app.clone();
            async move { sign_in(&app, &token).await.0 }
        });
        for status in futures_util::future::join_all(tries).await {
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
    }
    assert_eq!(accounts.asked.lock().unwrap().len(), 200);
    assert_eq!(places(&store).await, 0);
    assert_eq!(sign_in(&app, "slt_good").await.0, StatusCode::OK);
    assert_eq!(sign_in(&app, "sar_good").await.0, StatusCode::OK);
    assert_eq!(places(&store).await, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_code_leaves_nothing_behind() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let (app, _) = copy(store.clone(), &accounts.start().await).await;
    for (code, expected, kept) in [
        ("sac_unknown", StatusCode::UNAUTHORIZED, 0),
        ("sac_good", StatusCode::OK, 1),
        ("sac_lost", StatusCode::SERVICE_UNAVAILABLE, 2),
    ] {
        let begin = Some(json!({"identity_kind": "carbon"}));
        let (_, _, body) = request(&app, "POST", "/api/v1/auth/attempts", None, begin).await;
        let attempt = data(&body);
        let path = format!("/api/v1/auth/attempts/{}/exchange", attempt["attempt_id"].as_str().unwrap());
        let payload = json!({"state": attempt["state"], "code": code, "contract_version": 2});
        assert_eq!(request(&app, "POST", &path, None, Some(payload)).await.0, expected, "{code}");
        assert_eq!(places(&store).await, kept, "{code}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_token_which_accounts_took_or_may_have_taken_is_never_sent_again() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let address = accounts.start().await;
    let (one, _) = copy(store.clone(), &address).await;
    let (two, _) = copy(store.second_copy().await, &address).await;
    let endings = [
        ("good", StatusCode::OK),
        // Accounts took it, and then said that the new sign-in has ended already.
        ("ended", StatusCode::UNAUTHORIZED),
        ("lost", StatusCode::SERVICE_UNAVAILABLE),
        ("unreadable", StatusCode::SERVICE_UNAVAILABLE),
        ("busy", StatusCode::TOO_MANY_REQUESTS),
        ("secret", StatusCode::UNAUTHORIZED),
        ("request", StatusCode::BAD_GATEWAY),
    ];
    for prefix in ["slt_", "sar_"] {
        for (ending, first) in endings {
            let token = format!("{prefix}{ending}");
            assert_eq!(sign_in(&one, &token).await.0, first, "{token}");
            for app in [&one, &two] {
                let again = (StatusCode::CONFLICT, "accounts_token_already_submitted".to_owned());
                assert_eq!(sign_in(app, &token).await, again, "{token}");
            }
            assert_eq!(accounts.times_asked(&token), 1, "{token}");
        }
    }
    assert_eq!(places(&store).await, 14);
    assert_eq!(accounts.inspected.lock().unwrap().len(), 4, "only the tokens which were taken got that far");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_copies_with_one_token_ask_accounts_once() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let address = accounts.start().await;
    let (one, _) = copy(store.clone(), &address).await;
    let (two, _) = copy(store.second_copy().await, &address).await;
    for number in 0..10 {
        let token = format!("sar_{number}_good");
        let tries = (0..8).map(|number| {
            let (app, token) = (if number % 2 == 0 { one.clone() } else { two.clone() }, token.clone());
            tokio::spawn(async move { sign_in(&app, &token).await.0 })
        });
        let answers: Vec<_> = futures_util::future::join_all(tries).await.into_iter().map(Result::unwrap).collect();
        assert_eq!(answers.iter().filter(|status| **status == StatusCode::OK).count(), 1, "{answers:?}");
        assert_eq!(answers.iter().filter(|status| **status == StatusCode::CONFLICT).count(), 7, "{answers:?}");
        assert_eq!(accounts.times_asked(&token), 1);
    }
}

/// The caller goes away while Accounts still thinks about the token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_hangs_up_changes_nothing_about_the_place() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let (app, _) = copy(store.clone(), &accounts.start().await).await;
    for (token, left) in [("slt_unknown_slow", 0), ("slt_good_slow", 1)] {
        let refuse = left == 0;
        let calling = tokio::spawn({
            let app = app.clone();
            async move { sign_in(&app, token).await }
        });
        wait_until("the question to Accounts", async || accounts.times_asked(token) == 1).await;
        assert_eq!(places(&store).await, 1);
        calling.abort();
        assert!(calling.await.unwrap_err().is_cancelled());
        accounts.refuse_slow.store(refuse, Ordering::SeqCst);
        let inspected = accounts.inspected.lock().unwrap().len();
        accounts.go.notify_one();
        if refuse {
            wait_until("the end of the place", async || places(&store).await == 0).await;
        } else {
            wait_until("the end of the sign-in", async || {
                accounts.inspected.lock().unwrap().len() == inspected + 1
            })
            .await;
        }
        assert_eq!(places(&store).await, left);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_number_of_kept_tokens_has_no_limit_and_old_ones_are_forgotten() {
    let (accounts, store) = (Accounts::default(), Store::for_test().await);
    let address = accounts.start().await;
    let (app, state) = copy(store.clone(), &address).await;
    let (_, other) = copy(store.second_copy().await, &address).await;
    let now = Utc::now();
    for (name, days, count) in [("old", 902, 3), ("new", 900, 100_001)] {
        sqlx::query(
            "INSERT INTO accounts_token_operations (token_digest, operation, submitted_at) \
             SELECT $1 || number, 'refresh', $2 FROM generate_series(1, $3) AS number",
        )
        .bind(name)
        .bind((now - TimeDelta::days(days)).timestamp())
        .bind(count)
        .execute(store.pool())
        .await
        .unwrap();
    }
    assert_eq!(sign_in(&app, "slt_good").await.0, StatusCode::OK);
    assert_eq!(sign_in(&app, "sar_good").await.0, StatusCode::OK);
    assert_eq!(places(&store).await, 100_006);
    assert_eq!(state.forget_old_tokens_once(now).await.unwrap(), 3);
    assert_eq!(other.forget_old_tokens_once(now + TimeDelta::days(10)).await.unwrap(), 0, "one copy does it for all");
    assert_eq!(places(&store).await, 100_003);
    assert_eq!(sign_in(&app, "slt_good").await.0, StatusCode::CONFLICT);
}

/// Asks who somebody is, with the one token of this name.
async fn me(app: &Router, name: &str) -> StatusCode {
    static TOKENS: std::sync::LazyLock<StdMutex<HashMap<String, String>>> = std::sync::LazyLock::new(StdMutex::default);
    let token = TOKENS.lock().unwrap().entry(name.to_owned()).or_insert_with(|| token(name)).clone();
    request(app, "GET", "/api/v1/me", Some((&token, "browser")), None).await.0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn made_up_refresh_tokens_disturb_nobody_who_is_signed_in() {
    let accounts = Accounts::default();
    let (app, _) = copy(Store::for_test().await, &accounts.start().await).await;
    let person = "person";
    assert_eq!(me(&app, person).await, StatusCode::OK);

    let made_up = tokio::spawn({
        let app = app.clone();
        async move {
            for number in 0..100 {
                assert_eq!(sign_in(&app, &format!("sar_{number}_unknown")).await.0, StatusCode::UNAUTHORIZED);
            }
        }
    });
    while !made_up.is_finished() {
        assert_eq!(me(&app, person).await, StatusCode::OK);
    }
    made_up.await.unwrap();
    assert_eq!(accounts.times_inspected(person), 1, "the sign-in is still remembered");

    // Somebody whose sign-in is being looked at in this moment.
    let slow = "slow";
    let looking = tokio::spawn({
        let app = app.clone();
        async move { me(&app, slow).await }
    });
    wait_until("the question to Accounts", async || accounts.times_inspected(slow) == 1).await;
    for number in 100..105 {
        assert_eq!(sign_in(&app, &format!("sar_{number}_unknown")).await.0, StatusCode::UNAUTHORIZED);
    }
    accounts.go.notify_one();
    assert_eq!(looking.await.unwrap(), StatusCode::OK);
    assert_eq!(accounts.times_inspected(slow), 1);
}

/// 240 questions an hour were needed for one open page, when an answer counted for 15 seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_sign_in_costs_one_question_and_ends_at_once_when_accounts_says_so() {
    let accounts = Accounts::default();
    accounts.feed.store(true, Ordering::SeqCst);
    let (app, _) = copy(Store::for_test().await, &accounts.start().await).await;
    assert_eq!(me(&app, "feed").await, StatusCode::OK);
    wait_until("the connection for sign-outs", async || !accounts.listening.lock().unwrap().is_empty()).await;
    for _ in 0..100 {
        assert_eq!(me(&app, "feed").await, StatusCode::OK);
    }
    assert!(accounts.times_inspected("feed") <= 2, "once, and once more when the first came before the connection");
    accounts.sign_out("feed");
    wait_until("the sign-out", async || me(&app, "feed").await == StatusCode::UNAUTHORIZED).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_sign_out_cannot_undo_asks_accounts_every_time() {
    let accounts = Accounts::default();
    let (app, state) = copy(Store::for_test().await, &accounts.start().await).await;
    let token = token("gone");
    let auth = Some((token.as_str(), "browser"));
    let wish = json!({"incognito": true, "name": "work", "description": "a task", "ttl": "15m"});
    let (status, _, body) = request(&app, "POST", "/api/v1/sessions", auth, Some(wish.clone())).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let id = data(&body)["id"].as_str().unwrap().to_owned();
    // Signed out, and nobody told us: no webhook, no connection.
    accounts.ended.lock().unwrap().insert("gone".into());
    let session = format!("/api/v1/sessions/{id}");
    for (method, path, body) in [
        ("POST", "/api/v1/sessions".to_owned(), Some(wish)),
        ("GET", format!("{session}/connection"), None),
        ("POST", format!("{session}/live"), None),
        ("POST", format!("{session}/live/redeem"), Some(json!({"grant": "x"}))),
        ("POST", "/api/v1/profiles/any/end".to_owned(), Some(json!({"note": "done"}))),
    ] {
        let (status, headers, _) = request(&app, method, &path, auth, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(headers["x-sb-auth-rejected"], "1", "nothing was done yet");
    }
    let started: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions").fetch_one(state.store.pool()).await.unwrap();
    assert_eq!(started, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_token_which_cannot_be_checked_is_neither_good_nor_bad() {
    let accounts = Accounts::default();
    let (app, _) = copy(Store::for_test().await, &accounts.start().await).await;
    assert_eq!(me(&app, "known").await, StatusCode::OK);
    accounts.broken.store(true, Ordering::SeqCst);
    assert_eq!(me(&app, "known").await, StatusCode::OK, "an outage of Accounts signs nobody out");
    assert_eq!(me(&app, "new").await, StatusCode::SERVICE_UNAVAILABLE);
    // Not from this Accounts, and changed on the way: refused here, and never sent.
    accounts.broken.store(false, Ordering::SeqCst);
    let changed = token("changed").replace(".", "A.").replacen("A.", ".", 1);
    for wrong in [token_from("https://other.example", "other"), changed, "a.b.c".into()] {
        let (status, ..) = request(&app, "GET", "/api/v1/me", Some((&wrong, "browser")), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(accounts.times_inspected("other") + accounts.times_inspected("changed"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_named_by_the_webhook_is_asked_about_at_once() {
    let accounts = Accounts::default();
    let changes = Arc::new(AccountChanges::default());
    let (app, _) = copy_with(Store::for_test().await, &accounts.start().await, changes.clone()).await;
    assert_eq!(me(&app, "removed").await, StatusCode::OK);
    accounts.ended.lock().unwrap().insert("removed".into());
    changes.note("somebody else");
    assert_eq!(me(&app, "removed").await, StatusCode::OK);
    changes.note(ACCOUNT);
    assert_eq!(me(&app, "removed").await, StatusCode::UNAUTHORIZED);
}
