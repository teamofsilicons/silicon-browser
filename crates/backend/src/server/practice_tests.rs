// A trial run on a copy of the records.

use super::*;

#[tokio::test]
async fn a_practice_copy_serves_the_records_and_nothing_which_needs_a_provider() {
    let real = fixture().await;
    let auth = Some(("oat_owner", "browser"));
    let create = json!({ "name": "Shop", "location": "us" });
    let (_, _, body) = request(&real.app, "POST", "/api/profiles", auth, Some(create.clone())).await;
    let profile = data(&body)["id"].as_str().unwrap().to_owned();
    let start = json!({ "profile_id": profile, "name": "Shop", "description": "A task", "ttl": "15m" });
    let (status, _, body) = request(&real.app, "POST", "/api/sessions", auth, Some(start.clone())).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let live = data(&body)["id"].as_str().unwrap().to_owned();
    let expired = seed_expired_incognito(&real, "practice").await.id;
    let ended = seed_pending_recording_resolution(&real, "practice", Utc::now()).await.id;
    sqlx::query("UPDATE sessions SET provider_recording_url_enc = 'sb1.other.unreadable' WHERE id = $1")
        .bind(&ended)
        .execute(real.store.pool())
        .await
        .unwrap();
    let (stopped, asked) = (real.browser.stopped(), real.browser.state.lock().unwrap().get_calls);

    let mut state = real.state.clone().for_practice();
    // A practice copy has its own key, so it can read nothing that was sealed before.
    state.secrets = SecretBox::new(&[8; 32]);
    let app = router(state.clone());
    let call = async |method: &'static str, path: String, body: Option<Value>| {
        let (status, _, body) = request(&app, method, &path, auth, body).await;
        (status, serde_json::from_slice::<Value>(&body).unwrap())
    };

    for path in [
        "/api/me".into(),
        "/api/services".into(),
        "/api/profiles".into(),
        format!("/api/profiles/{profile}"),
        "/api/sessions".into(),
        format!("/api/sessions/{live}"),
        format!("/api/sessions/{expired}"),
        "/api/recordings".into(),
        format!("/api/recordings/{ended}"),
        "/api/usage".into(),
        format!("/api/usage/{live}"),
    ] {
        let (status, body) = call("GET", path.clone(), None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let (status, body) =
        call("PATCH", format!("/api/profiles/{profile}"), Some(json!({ "access": ["c:friend"] }))).await;
    assert_eq!(status, StatusCode::OK, "our own records can change: {body}");

    let end = Some(json!({ "note": "done" }));
    let grant = serde_json::to_string(&LiveGrant {
        version: 1,
        org_id: "browser",
        session_id: &live,
        expires_at: Utc::now() + TimeDelta::minutes(5),
    });
    let grant = state.secrets.seal_for(&live_grant_context("browser", &live), &grant.unwrap()).unwrap();
    for (method, path, body) in [
        ("POST", "/api/profiles".into(), Some(create)),
        ("PATCH", format!("/api/profiles/{profile}"), Some(json!({ "name": "Other" }))),
        ("POST", "/api/sessions".into(), Some(start)),
        (
            "POST",
            "/api/sessions".into(),
            Some(json!({ "incognito": true, "name": "New", "description": "A task", "ttl": "15m" })),
        ),
        ("POST", format!("/api/sessions/{live}/end"), end.clone()),
        ("POST", format!("/api/sessions/{expired}/end"), end),
        ("POST", format!("/api/sessions/{live}/live"), None),
        ("POST", format!("/api/sessions/{live}/live/redeem"), Some(json!({ "grant": grant }))),
        ("GET", format!("/api/sessions/{live}/connection"), None),
        ("GET", "/api/usage/limits".into(), None),
        ("POST", "/api/search".into(), Some(json!({ "query": "shoes" }))),
        ("POST", "/api/fetch".into(), Some(json!({ "urls": ["https://example.com"] }))),
    ] {
        let (status, body) = call(method, path.clone(), body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method} {path}: {body}");
        assert_eq!(body["error"]["code"], "practice_copy", "{method} {path}: {body}");
    }
    let unknown = Uuid::now_v7();
    assert_eq!(call("GET", format!("/api/sessions/{unknown}/connection"), None).await.0, StatusCode::NOT_FOUND);

    // Nothing runs on a timer, so this ends at once.
    tokio::time::timeout(Duration::from_secs(1), spawn_ttl_reaper(state, Duration::from_millis(1)))
        .await
        .expect("no timer runs")
        .unwrap();
    let now = (real.browser.stopped(), real.browser.state.lock().unwrap().get_calls);
    assert_eq!(now, (stopped, asked), "no browser was touched");
    let profiles = real.store.provisioning_profiles().await.unwrap();
    assert!(profiles.is_empty(), "nothing was reserved for a provider either");
}
