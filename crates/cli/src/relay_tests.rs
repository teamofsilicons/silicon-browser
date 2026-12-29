use flate2::{Compress, Compression, FlushCompress};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::{accept_async, connect_async};

use super::*;

fn known() -> Known {
    Known { vouch: true, ..Known::default() }
}

fn ask(known: &mut Known, request: Value) -> (bool, Option<Value>) {
    let (forward, answer) = known.outgoing(&request.to_string());
    (forward, answer.map(|answer| serde_json::from_str(&answer).unwrap()))
}

fn hear(known: &mut Known, message: Value) -> bool {
    known.incoming(&message.to_string())
}

#[test]
fn a_health_check_is_answered_only_while_the_browser_is_heard() {
    let mut known = known();
    let check = |id| json!({ "id": id, "method": "Browser.getVersion" });
    assert_eq!(ask(&mut known, check(1)), (true, None));
    assert!(hear(&mut known, json!({ "id": 1, "result": { "product": "Chrome/1", "nested": { "a": [1] } } })));
    assert_eq!(
        ask(&mut known, check(2)),
        (false, Some(json!({ "id": 2, "result": { "product": "Chrome/1", "nested": { "a": [1] } } })))
    );
    known.vouch = false;
    assert_eq!(ask(&mut known, check(3)), (true, None));
}

#[test]
fn a_failed_health_check_is_never_remembered() {
    let mut known = known();
    ask(&mut known, json!({ "id": 1, "method": "Browser.getVersion" }));
    assert!(hear(&mut known, json!({ "id": 1, "error": { "code": -1, "message": "gone" } })));
    assert_eq!(ask(&mut known, json!({ "id": 2, "method": "Browser.getVersion" })), (true, None));
}

#[test]
fn features_are_remembered_per_page_until_they_are_turned_off() {
    let mut known = known();
    let request = |id, method: &str, page: &str| json!({ "id": id, "method": method, "params": {}, "sessionId": page });
    assert_eq!(ask(&mut known, request(1, "DOM.enable", "a")), (true, None));
    assert_eq!(ask(&mut known, request(2, "DOM.enable", "a")), (true, None), "not confirmed yet");
    hear(&mut known, json!({ "id": 1, "result": {}, "sessionId": "a" }));
    let again = ask(&mut known, request(3, "DOM.enable", "a"));
    assert_eq!(again, (false, Some(json!({ "id": 3, "result": {}, "sessionId": "a" }))));
    assert!(ask(&mut known, request(4, "DOM.enable", "b")).0, "another page");
    assert!(ask(&mut known, request(5, "Network.enable", "a")).0, "another feature");

    assert!(ask(&mut known, request(6, "DOM.disable", "a")).0);
    assert!(ask(&mut known, request(7, "DOM.enable", "a")).0);
    hear(&mut known, json!({ "id": 7, "result": {} }));
    assert!(!ask(&mut known, request(8, "DOM.enable", "a")).0);
    assert!(hear(&mut known, json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "a" } })));
    assert!(ask(&mut known, request(9, "DOM.enable", "a")).0, "the page is gone");
}

#[test]
fn a_click_waits_only_for_its_release() {
    let mut known = known();
    let mouse = |id, kind: &str| json!({ "id": id, "method": "Input.dispatchMouseEvent", "params": { "x": 1, "type": kind }, "sessionId": "a" });
    for (id, kind) in [(1, "mouseMoved"), (2, "mousePressed")] {
        assert_eq!(ask(&mut known, mouse(id, kind)), (true, Some(json!({ "id": id, "result": {}, "sessionId": "a" }))));
    }
    assert_eq!(ask(&mut known, mouse(3, "mouseReleased")), (true, None));
    assert!(!hear(&mut known, json!({ "id": 1, "result": {} })));
    assert!(!hear(&mut known, json!({ "id": 2, "error": { "message": "x" } })));
    assert!(hear(&mut known, json!({ "id": 3, "result": {} })));
    assert!(known.answered.is_empty());
}

#[test]
fn a_tab_which_closes_fails_what_it_never_answered() {
    let mut known = known();
    let evaluate = |id, page: &str| json!({ "id": id, "method": "Runtime.evaluate", "sessionId": page });
    for (id, page) in [(1, "a"), (2, "a"), (3, "b")] {
        ask(&mut known, evaluate(id, page));
    }
    hear(&mut known, json!({ "id": 1, "result": {}, "sessionId": "a" }));
    hear(&mut known, json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "a" } }));
    let closed: Vec<Value> = known.extra.iter().map(|answer| serde_json::from_str(answer).unwrap()).collect();
    assert_eq!(closed, [json!({ "id": 2, "error": { "code": -32000, "message": "Target closed" }, "sessionId": "a" })]);
    assert_eq!(known.waiting.keys().collect::<Vec<_>>(), [&3]);
}

const PAGE: &str = "a";
fn evaluate(id: u64, expression: &str) -> Value {
    let params = json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
    json!({ "id": id, "method": "Runtime.evaluate", "params": params, "sessionId": PAGE })
}
fn call(id: u64, function: &str) -> Value {
    let params =
        json!({ "functionDeclaration": function, "objectId": "1", "returnByValue": true, "awaitPromise": false });
    json!({ "id": id, "method": "Runtime.callFunctionOn", "params": params, "sessionId": PAGE })
}
fn value(id: u64, value: &str) -> Value {
    json!({ "id": id, "result": { "result": { "type": "string", "value": value } }, "sessionId": PAGE })
}
/// The questions which were asked early, as (ID, expression).
fn early(known: &mut Known) -> Vec<(u64, String)> {
    let questions = known.early.drain(..).map(|text| serde_json::from_str::<Value>(&text).unwrap());
    questions
        .map(|asked| {
            assert_eq!(asked, evaluate(asked["id"].as_u64().unwrap(), asked["params"]["expression"].as_str().unwrap()));
            (asked["id"].as_u64().unwrap(), asked["params"]["expression"].as_str().unwrap().to_owned())
        })
        .collect()
}
fn extra(known: &mut Known) -> Vec<Value> {
    known.extra.drain(..).map(|text| serde_json::from_str(&text).unwrap()).collect()
}
const TEXT: &str = "function() { return this.innerText || this.textContent || ''; }";

#[test]
fn the_address_is_asked_along_with_a_question_which_only_reads() {
    for reads in [
        call(1, TEXT),
        json!({ "id": 1, "method": "Runtime.evaluate", "sessionId": PAGE, "params": {
            "expression": "\n(function() {\n    var results = [];\n    if (!document.body) return results;\n})()",
            "returnByValue": true, "awaitPromise": false } }),
    ] {
        let mut known = known();
        assert_eq!(ask(&mut known, reads), (true, None));
        let asked = early(&mut known);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, "location.href");
        assert!(hear(&mut known, value(1, "text")), "its own answer passes");
        // The answer is there before the controller asks.
        assert!(!hear(&mut known, value(asked[0].0, "https://a.example/")));
        assert_eq!(ask(&mut known, evaluate(2, "location.href")), (false, Some(value(2, "https://a.example/"))));
        assert!(ask(&mut known, evaluate(3, "location.href")).0, "an early answer counts once");
        // Or it comes after.
        ask(&mut known, call(4, TEXT));
        let asked = early(&mut known);
        assert_eq!(ask(&mut known, evaluate(5, "location.href")), (false, None));
        assert!(!hear(&mut known, value(asked[0].0, "https://b.example/")));
        assert_eq!(extra(&mut known), [value(5, "https://b.example/")]);
        assert!(known.ahead.is_empty() && !known.waiting.contains_key(&5));
    }
}

#[test]
fn an_early_address_is_dropped_when_anything_happens_in_between() {
    let event = |method: &str| json!({ "method": method, "params": {}, "sessionId": PAGE });
    for moved in MOVES.map(event) {
        let mut known = known();
        ask(&mut known, call(1, TEXT));
        let asked = early(&mut known);
        hear(&mut known, value(asked[0].0, "https://old.example/"));
        assert!(hear(&mut known, moved));
        assert_eq!(ask(&mut known, evaluate(2, "location.href")), (true, None), "the browser is asked again");
    }
    let mut known = known();
    ask(&mut known, call(1, TEXT));
    let asked = early(&mut known);
    assert!(ask(&mut known, evaluate(2, "location.href = '/next'")).0);
    assert!(!hear(&mut known, value(asked[0].0, "https://old.example/")), "nobody asked for this number");
    assert!(ask(&mut known, evaluate(3, "location.href")).0);
    assert!(early(&mut known).is_empty(), "nothing is asked early after a program of the user");
    // Another tab, another context, and a failure.
    ask(&mut known, call(4, TEXT));
    let asked = early(&mut known);
    let mut other = evaluate(5, "location.href");
    other["sessionId"] = json!("b");
    assert!(ask(&mut known, other).0);
    assert!(!hear(&mut known, json!({ "id": asked[0].0, "error": { "code": -1, "message": "gone" } })));
    assert!(ask(&mut known, evaluate(6, "location.href")).0);
    ask(&mut known, call(7, TEXT));
    let mut other = evaluate(8, "location.href");
    other["params"]["contextId"] = json!(3);
    assert!(ask(&mut known, other).0);
}

#[test]
fn a_failed_early_question_which_is_awaited_says_so() {
    let mut known = known();
    ask(&mut known, call(1, TEXT));
    let asked = early(&mut known);
    ask(&mut known, evaluate(2, "location.href"));
    let error = json!({ "code": -32000, "message": "Cannot find context" });
    assert!(!hear(&mut known, json!({ "id": asked[0].0, "error": error })));
    assert_eq!(extra(&mut known), [json!({ "id": 2, "error": error, "sessionId": PAGE })]);
    hear(&mut known, value(1, "text"));
    // The tab closes instead.
    ask(&mut known, call(3, TEXT));
    ask(&mut known, evaluate(4, "location.href"));
    hear(&mut known, json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": PAGE } }));
    let mut failed: Vec<_> = extra(&mut known).iter().map(|failure| failure["id"].as_u64().unwrap()).collect();
    failed.sort_unstable();
    assert_eq!(failed, [3, 4]);
}

#[test]
fn opening_a_page_asks_for_its_address_and_title_at_once() {
    let mut known = known();
    let open =
        json!({ "id": 1, "method": "Page.navigate", "params": { "url": "https://a.example" }, "sessionId": PAGE });
    assert_eq!(ask(&mut known, open), (true, None));
    assert!(early(&mut known).is_empty(), "the page is not there yet");
    hear(&mut known, json!({ "method": "Page.frameNavigated", "params": {}, "sessionId": PAGE }));
    assert_eq!(ask(&mut known, evaluate(2, "location.href")), (true, None));
    let asked = early(&mut known);
    assert_eq!(asked.iter().map(|one| one.1.as_str()).collect::<Vec<_>>(), ["document.title", "location.href"]);
    assert!(hear(&mut known, value(2, "https://a.example/")));
    hear(&mut known, value(asked[0].0, "A"));
    hear(&mut known, value(asked[1].0, "https://a.example/"));
    assert_eq!(ask(&mut known, evaluate(3, "document.title")), (false, Some(value(3, "A"))));
    assert_eq!(ask(&mut known, evaluate(4, "location.href")), (false, Some(value(4, "https://a.example/"))));
    assert!(ask(&mut known, evaluate(5, "document.title")).0);
}

#[test]
fn a_key_waits_only_for_its_release_and_typing_for_the_field() {
    let mut known = known();
    let key = |id, kind: &str| {
        json!({ "id": id, "method": "Input.dispatchKeyEvent", "sessionId": PAGE,
        "params": { "type": kind, "key": "Enter" } })
    };
    let done = |id| Some(json!({ "id": id, "result": {}, "sessionId": PAGE }));
    assert_eq!(ask(&mut known, key(1, "keyDown")), (true, done(1)));
    assert_eq!(ask(&mut known, key(2, "keyUp")), (true, None));
    assert!(!hear(&mut known, json!({ "id": 1, "result": {} })), "answered already");
    assert!(hear(&mut known, json!({ "id": 2, "result": {} })));

    let focused = json!({ "id": 3, "result": { "result": { "type": "undefined" } }, "sessionId": PAGE });
    assert_eq!(ask(&mut known, call(3, "function() { this.focus(); }")), (true, Some(focused)));
    let select = call(4, "function() {\n                    this.select && this.select();\n}");
    assert_eq!(ask(&mut known, select), (true, None), "nothing is typed before the field has answered");
    assert_eq!(ask(&mut known, call(5, "function() { this.focus(); steal() }")), (true, None));
}

#[test]
fn everything_else_passes_untouched() {
    let mut known = known();
    for request in [
        json!({ "id": 1, "method": "Page.navigate", "params": { "url": "https://example.com" } }),
        json!({ "id": 2, "method": "DOM.enable", "params": { "includeWhitespace": "all" } }),
        json!({ "id": 3, "method": "Browser.getVersion", "sessionId": "a" }),
        json!("unexpected"),
    ] {
        assert_eq!(ask(&mut known, request), (true, None));
    }
    assert!(hear(&mut known, json!({ "id": 9, "result": { "id": 1 } })));
    assert!(known.incoming("not json"));
}

/// A browser which answers everything with the method it was asked for.
async fn browser() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/devtools", listener.local_addr().unwrap());
    let (seen, methods) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut socket = accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else { continue };
                    let request: Value = serde_json::from_str(&text).unwrap();
                    let method = request["method"].as_str().unwrap().to_owned();
                    let answer = json!({ "id": request["id"], "result": { "method": method } });
                    let _ = seen.send(method.clone());
                    if method == "Browser.crash" {
                        return;
                    }
                    socket.send(Message::text(answer.to_string())).await.unwrap();
                }
            });
        }
    });
    (url, methods)
}

#[tokio::test]
async fn a_controller_reaches_its_browser_and_reconnects_after_a_crash() {
    let (url, mut methods) = browser().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = tokio::spawn(serve(
        listener,
        "secret".into(),
        async { Ok(Ok(url)) },
        Utc::now() + chrono::Duration::minutes(5),
        || true,
    ));

    assert!(connect_async(format!("ws://{address}/guess")).await.is_err());
    for _ in 0..2 {
        let (mut controller, _) = connect_async(format!("ws://{address}/secret")).await.unwrap();
        for id in 1..=3 {
            controller
                .send(Message::text(json!({ "id": id, "method": "Browser.getVersion" }).to_string()))
                .await
                .unwrap();
            let answer = controller.next().await.unwrap().unwrap().into_text().unwrap();
            let answer: Value = serde_json::from_str(&answer).unwrap();
            assert_eq!(answer, json!({ "id": id, "result": { "method": "Browser.getVersion" } }));
        }
        controller.send(Message::text(json!({ "id": 9, "method": "Browser.crash" }).to_string())).await.unwrap();
        let end = tokio::time::timeout(Duration::from_secs(5), controller.next()).await.expect("must not hang");
        assert!(matches!(end, None | Some(Ok(Message::Close(_)) | Err(_))));
    }
    let mut seen = Vec::new();
    while let Ok(method) = methods.try_recv() {
        seen.push(method);
    }
    assert_eq!(seen, ["Browser.getVersion", "Browser.crash", "Browser.getVersion", "Browser.crash"]);
    assert!(!relay.is_finished());
    relay.abort();
}

fn deflate(stream: &mut Compress, message: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::with_capacity(message.len() + 64);
    stream.compress_vec(message, &mut compressed, FlushCompress::Sync).unwrap();
    assert!(compressed.ends_with(&[0, 0, 0xff, 0xff]));
    compressed.truncate(compressed.len() - 4);
    compressed
}

#[test]
fn compressed_messages_may_refer_to_earlier_ones() {
    let mut stream = Compress::new(Compression::default(), false);
    let mut inflate = Inflate::default();
    let long = "a page with many words ".repeat(50_000);
    let first = deflate(&mut stream, long.as_bytes());
    let second = deflate(&mut stream, long.as_bytes());
    assert_eq!(inflate.inflate(&first).unwrap(), long.as_bytes());
    assert_eq!(inflate.inflate(&second).unwrap(), long.as_bytes());
    assert_eq!(inflate.inflate(&deflate(&mut stream, b"")).unwrap(), b"");

    let mut finished = Vec::with_capacity(64);
    Compress::new(Compression::default(), false).compress_vec(b"end", &mut finished, FlushCompress::Finish).unwrap();
    let mut inflate = Inflate::default();
    assert_eq!(inflate.inflate(&finished).unwrap(), b"end");
    assert_eq!(inflate.inflate(&finished).unwrap(), b"end");
    assert!(inflate.inflate(b"not compressed at all").is_err());
}

#[tokio::test]
async fn large_answers_travel_compressed_and_arrive_whole() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/devtools?token=1", listener.local_addr().unwrap());
    let tree = json!({ "id": 1, "result": { "nodes": vec!["Größe 日本 🙂"; 60_000] } }).to_string();
    let answer = tree.clone();
    let browser = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            request.push(char::from(stream.read_u8().await.unwrap()));
        }
        assert!(request.starts_with("GET /devtools?token=1 HTTP/1.1\r\n"));
        let header = |name: &str| {
            let line = request.lines().find(|line| line.to_lowercase().starts_with(name));
            line.unwrap_or_else(|| panic!("no {name}")).split_once(": ").unwrap().1.to_owned()
        };
        assert_eq!(header("sec-websocket-extensions"), "permessage-deflate");
        let accept = derive_accept_key(header("sec-websocket-key").as_bytes());
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: permessage-deflate; client_no_context_takeover\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        // The relay's ping or the request: either shows that it accepted the answer.
        stream.read_u8().await.unwrap();
        // Two fragments. Only the first says that the message is compressed.
        let compressed = deflate(&mut Compress::new(Compression::default(), false), answer.as_bytes());
        assert!(compressed.len() * 10 < answer.len());
        let (first, last) = compressed.split_at(compressed.len() / 2);
        for (start, part) in [(0x41, first), (0x80, last)] {
            stream.write_all(&[start, 126]).await.unwrap();
            stream.write_u16(part.len().try_into().unwrap()).await.unwrap();
            stream.write_all(part).await.unwrap();
        }
        let _ = stream.read_to_end(&mut Vec::new()).await;
    });
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = relay.local_addr().unwrap();
    let expires_at = Utc::now() + chrono::Duration::minutes(5);
    let relay = tokio::spawn(serve(relay, "secret".into(), async { Ok(Ok(url)) }, expires_at, || true));
    let (mut controller, _) = connect_async(format!("ws://{address}/secret")).await.unwrap();
    controller.send(Message::text(r#"{"id":1,"method":"Accessibility.getFullAXTree"}"#)).await.unwrap();
    let received = controller.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(received.as_str() == tree);
    controller.close(None).await.unwrap();
    browser.await.unwrap();
    relay.abort();
}

#[tokio::test(start_paused = true)]
async fn a_relay_ends_soon_after_its_session_was_ended() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let started = tokio::time::Instant::now();
    let expires_at = Utc::now() + chrono::Duration::minutes(5);
    serve(listener, "secret".into(), async { Ok(Ok("ws://127.0.0.1:9/".into())) }, expires_at, || false).await.unwrap();
    assert!(started.elapsed() <= LOOK);
}

#[tokio::test(start_paused = true)]
async fn a_relay_ends_with_its_session_or_without_a_controller() {
    for lifetime in [1, 600] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let expires_at = Utc::now() + chrono::Duration::seconds(lifetime);
        let started = tokio::time::Instant::now();
        serve(listener, "secret".into(), async { Ok(Ok("ws://127.0.0.1:9/".into())) }, expires_at, || true)
            .await
            .unwrap();
        assert!(started.elapsed() <= Duration::from_secs(lifetime.unsigned_abs()).min(IDLE + Duration::from_secs(1)));
    }
}
