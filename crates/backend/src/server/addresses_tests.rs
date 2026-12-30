// `/v1` is the address, and `/api/v1` stays for programs from before 4.0.

use super::*;

const BOTH: [&str; 2] = ["/v1", "/api/v1"];

#[tokio::test]
async fn both_addresses_lead_to_every_route() {
    let fixture = fixture().await;
    let document: Value =
        serde_json::from_str(&crate::openapi::served("https://a.example", "https://b.example")).unwrap();
    let mut called = 0;
    for (path, methods) in document["paths"].as_object().unwrap() {
        let path = path.replace("{profile_id}", "unknown").replace("{session_id}", "unknown");
        for method in methods.as_object().unwrap().keys() {
            let method = if method == "get" {
                "GET"
            } else if method == "post" {
                "POST"
            } else {
                "PATCH"
            };
            let mut answers = Vec::new();
            for address in BOTH {
                let uri = path.replacen("/v1", address, 1);
                let (status, _, body) = request(&fixture.app, method, &uri, None, None).await;
                let body: Value = serde_json::from_slice(&body).unwrap();
                let code = body["error"]["code"].as_str().unwrap_or_default().to_owned();
                assert!(!matches!(code.as_str(), "route_not_found" | "method_not_allowed"), "{method} {uri}");
                assert_eq!(body["error"].is_object(), body["error"]["hint"].is_string(), "{method} {uri}");
                answers.push((status, code));
            }
            assert_eq!(answers[0], answers[1], "{method} {path}");
            called += 1;
        }
    }
    assert!(called > 20);
    for wrong in ["/", "/v1", "/api/v1", "/api/v2/me", "/api/v1x/me", "/api/v1//me", "/v1/nothing", "/api/v1/api/v1/me"]
    {
        let (status, _, body) = request(&fixture.app, "GET", wrong, Some(("oat_owner", "browser")), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
        assert!(String::from_utf8_lossy(&body).contains("route_not_found"));
    }
}

#[tokio::test]
async fn a_list_without_a_limit_is_a_page_of_50_and_complete_at_the_old_address() {
    let fixture = fixture().await;
    let auth = Some(("oat_owner", "browser"));
    for number in 0..53 {
        let wanted = json!({ "name": format!("Number {number}"), "location": "us" });
        assert_eq!(request(&fixture.app, "POST", "/v1/profiles", auth, Some(wanted)).await.0, StatusCode::OK);
    }
    let read = async |uri: String| -> Value {
        let (status, _, body) = request(&fixture.app, "GET", &uri, auth, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        serde_json::from_slice(&body).unwrap()
    };
    let page = read("/v1/profiles".into()).await;
    assert_eq!(page["data"].as_array().unwrap().len(), 50);
    let rest = read(format!("/v1/profiles?cursor={}", page["next_cursor"].as_str().unwrap())).await;
    assert_eq!(rest["data"].as_array().unwrap().len(), 3);
    assert!(rest.get("next_cursor").is_none());
    let whole = read("/api/v1/profiles".into()).await;
    assert_eq!(whole["data"].as_array().unwrap().len(), 53);
    assert!(whole.get("next_cursor").is_none());
    assert_eq!(read("/api/v1/profiles?limit=2".into()).await["data"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn only_the_website_signs_in_at_either_address() {
    let app = production_router(fixture().await.state);
    for address in BOTH {
        for (origin, path, allowed) in [
            ("https://browser.example", "/auth/attempts", true),
            ("https://other.example", "/auth/attempts", false),
            ("https://other.example", "/profiles", true),
        ] {
            let asked = Request::builder()
                .method("OPTIONS")
                .uri(format!("{address}{path}"))
                .header("origin", origin)
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap();
            let answer = app.clone().oneshot(asked).await.unwrap();
            assert_eq!(
                answer.headers().contains_key("access-control-allow-origin"),
                allowed,
                "{origin} {address}{path}"
            );
        }
    }
}

#[tokio::test]
async fn health_is_one_word() {
    let fixture = fixture().await;
    for path in ["/health", "/healthz"] {
        let (status, _, body) = request(&fixture.app, "GET", path, None, None).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, b"ok".as_slice()));
    }
}

#[tokio::test]
async fn a_running_browser_is_asked_for_its_costs_once_a_minute() {
    let fixture = fixture().await;
    let wish = json!({"incognito": true, "name": "work", "description": "a task", "ttl": "15m"});
    let auth = Some(("oat_owner", "browser"));
    let (_, _, body) = request(&fixture.app, "POST", "/v1/sessions", auth, Some(wish)).await;
    let id = data(&body)["id"].as_str().unwrap().to_owned();
    for _ in 0..5 {
        for path in ["sessions", "usage"] {
            let (status, ..) = request(&fixture.app, "GET", &format!("/v1/{path}/{id}"), auth, None).await;
            assert_eq!(status, StatusCode::OK);
        }
    }
    assert_eq!(fixture.browser.state.lock().unwrap().get_calls, 1);
}
