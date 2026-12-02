//! The `access` plugin on a real node: user accounts, sessions sandboxed per
//! user, rights, the admin center and fail2ban (BLOCK answers 403,
//! IGNORE_BLOCK closes the connection without a byte).
#![cfg(feature = "plugin-access")]

mod common;

use common::*;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wavyzon_testkit::{TestClient, TestClientError};

const ADMIN: &str = "admin-token-for-the-tests";

async fn admin(n: &TestNode, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    call_with(method, &n.url(path), body, Some(ADMIN)).await
}

/// A new user's id and token.
async fn user(n: &TestNode, name: &str, scopes: &[&str]) -> (String, String) {
    let (status, body) = admin(
        n,
        Method::POST,
        "/v4/admin/users",
        Some(json!({ "name": name, "scopes": scopes })),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    (
        body["user"]["id"].as_str().unwrap().to_string(),
        body["token"].as_str().unwrap().to_string(),
    )
}

async fn connect(n: &TestNode, token: &str) -> Result<TestClient, TestClientError> {
    TestClient::builder(&n.base)
        .password(token)
        .user_id("100")
        .api("v4")
        .connect()
        .await
}

#[tokio::test]
async fn sessions_and_players_belong_to_their_user() {
    let n = start(&[("WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN", ADMIN)]).await;
    let (_, alice) = user(&n, "alice", &["players", "tracks", "node"]).await;
    let (_, bob) = user(&n, "bob", &["players", "tracks", "node"]).await;
    // The admin API wants the admin token, not a user's nor the password.
    for wrong in [alice.as_str(), PASSWORD] {
        let (status, _) = call_with(Method::GET, &n.url("/v4/admin/overview"), None, Some(wrong)).await;
        assert_eq!(status, 401);
    }

    let a = connect(&n, &alice).await.unwrap();
    let players = format!("/v4/sessions/{}/players", a.session_id());
    let (status, _) = call_with(Method::GET, &n.url(&players), None, Some(&alice)).await;
    assert_eq!(status, 200, "the owner reaches its session");
    for other in [bob.as_str(), PASSWORD] {
        let (status, body) = call_with(Method::GET, &n.url(&players), None, Some(other)).await;
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["message"], "unknown session");
    }
    // The same session id percent-encoded: the handler decodes it, so must the check.
    let id = a.session_id();
    let encoded: String = id.bytes().map(|b| format!("%{b:02X}")).collect();
    let (status, body) = call_with(
        Method::GET,
        &n.url(&format!("/v4/sessions/{encoded}/players")),
        None,
        Some(&bob),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["message"], "unknown session");
    let (status, _) = call_with(
        Method::GET,
        &n.url(&format!("/v4/sessions/{encoded}/players")),
        None,
        Some(&alice),
    )
    .await;
    assert_eq!(status, 200, "the owner reaches it encoded too");

    // Bob can't take Alice's session over by resuming it.
    a.close().await;
    let b = TestClient::builder(&n.base)
        .password(&bob)
        .user_id("100")
        .api("v4")
        .resume(a.session_id())
        .connect()
        .await
        .unwrap();
    assert!(!b.resumed());
    assert_ne!(b.session_id(), a.session_id());

    // The overview counts sessions per user.
    let (_, o) = admin(&n, Method::GET, "/v4/admin/overview", None).await;
    let bob_row = o["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "bob")
        .unwrap();
    assert_eq!(bob_row["sessions"], 1, "{o}");
    n.stop().await;
}

#[tokio::test]
async fn rights_and_deleting_a_user() {
    let n = start(&[("WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN", ADMIN)]).await;
    let (_, search_only) = user(&n, "search", &["tracks"]).await;
    let err = connect(&n, &search_only).await.err().unwrap();
    assert!(matches!(err, TestClientError::Status { status: 403, .. }), "{err}");
    let (status, _) = call_with(
        Method::GET,
        &n.url("/v4/loadtracks?identifier=testtonesearch:440"),
        None,
        Some(&search_only),
    )
    .await;
    assert_eq!(status, 200);

    // Deleting a user closes its sessions and stops its token.
    let (id, bot) = user(&n, "bot", &["players", "node"]).await;
    let c = connect(&n, &bot).await.unwrap();
    let (status, _) = admin(&n, Method::DELETE, &format!("/v4/admin/users/{id}"), None).await;
    assert_eq!(status, 204);
    for _ in 0..100 {
        if c.closed().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(c.closed().is_some(), "the deleted user's websocket is closed");
    let (status, _) = call_with(Method::GET, &n.url("/v4/info"), None, Some(&bot)).await;
    assert_eq!(status, 401);
    n.stop().await;
}

#[tokio::test]
async fn the_admin_center_page_and_a_magic_link() {
    let n = start(&[("WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN", ADMIN)]).await;
    let page = reqwest::get(n.url("/v4/admin-center")).await.unwrap();
    assert_eq!(page.status(), 200);
    let csp = page.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert!(page.text().await.unwrap().contains("Admin center"));

    let (id, old) = user(&n, "bot", &["node"]).await;
    let (_, link) = admin(&n, Method::POST, &format!("/v4/admin/users/{id}/link"), None).await;
    let code = link["code"].as_str().unwrap();
    let (status, claimed) = call_with(Method::POST, &n.url(&format!("/v4/claim/{code}")), None, None).await;
    assert_eq!(status, 200, "{claimed}");
    let new = claimed["token"].as_str().unwrap();
    assert_eq!(call_with(Method::GET, &n.url("/v4/info"), None, Some(new)).await.0, 200);
    assert_eq!(
        call_with(Method::GET, &n.url("/v4/info"), None, Some(&old)).await.0,
        401
    );
    let (status, _) = call_with(Method::POST, &n.url(&format!("/v4/claim/{code}")), None, None).await;
    assert_eq!(status, 404, "a link is spent once");
    n.stop().await;
}

#[tokio::test]
async fn without_settings_the_plugin_does_nothing() {
    let n = start(&[]).await;
    let (status, _) = call_with(Method::GET, &n.url("/v4/admin-center"), None, Some(PASSWORD)).await;
    assert_eq!(status, 404);
    let (status, _) = call_with(Method::GET, &n.url("/v4/info"), None, Some(PASSWORD)).await;
    assert_eq!(status, 200);
    n.stop().await;
}

#[tokio::test]
async fn fail2ban_block_answers_403() {
    let n = start(&[("WAVYZON_PLUGIN_ACCESS_FAIL2BAN", "2:1h:BLOCK")]).await;
    for _ in 0..2 {
        let (status, _) = call_with(Method::GET, &n.url("/v4/info"), None, Some("wrong")).await;
        assert_eq!(status, 401);
    }
    // Blocked: even the right password is refused.
    let (status, body) = call_with(Method::GET, &n.url("/v4/info"), None, Some(PASSWORD)).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["message"], "this address is blocked");
    n.stop().await;
}

#[tokio::test]
async fn fail2ban_ignore_block_never_answers() {
    let n = start(&[("WAVYZON_PLUGIN_ACCESS_FAIL2BAN", "1:1h:IGNORE_BLOCK")]).await;
    let (status, _) = call_with(Method::GET, &n.url("/v4/info"), None, Some("wrong")).await;
    assert_eq!(status, 401, "the failure that blocks is still answered");
    let addr = n.base.trim_start_matches("http://").to_string();
    let mut tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let _ = tcp
        .write_all(format!("GET /v4/info HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {PASSWORD}\r\n\r\n").as_bytes())
        .await;
    let mut buf = Vec::new();
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), tcp.read_to_end(&mut buf)).await;
    assert!(
        matches!(read, Ok(Ok(0)) | Ok(Err(_))),
        "closed without an answer: {read:?}"
    );
    assert!(buf.is_empty());
    n.stop().await;
}

#[tokio::test]
async fn behind_a_trusted_proxy_only_the_client_is_ignored() {
    // The test client connects from 127.0.0.1: here, that is the proxy.
    let n = start(&[
        ("WAVYZON_PLUGIN_ACCESS_FAIL2BAN", "1:1h:IGNORE"),
        ("WAVYZON_PLUGIN_ACCESS_TRUSTED_PROXIES", "127.0.0.1"),
    ])
    .await;
    // A fresh connection per request: a dropped one must not be reused.
    let get = |client: &'static str, auth: Option<&'static str>| {
        let mut req = reqwest::Client::new()
            .get(n.url("/v4/info"))
            .header("X-Forwarded-For", client);
        if let Some(a) = auth {
            req = req.header("Authorization", a);
        }
        req.send()
    };
    // No credentials at all (a favicon, a crawler): refused, never counted.
    for _ in 0..3 {
        assert_eq!(get("203.0.113.9", None).await.unwrap().status(), 401);
    }
    assert_eq!(get("203.0.113.9", Some(PASSWORD)).await.unwrap().status(), 200);
    // A wrong password: from now on that client gets no answer at all...
    assert_eq!(get("203.0.113.9", Some("wrong")).await.unwrap().status(), 401);
    assert!(
        get("203.0.113.9", Some(PASSWORD)).await.is_err(),
        "closed without an answer"
    );
    // ...while the proxy keeps serving everyone else.
    assert_eq!(get("203.0.113.10", Some(PASSWORD)).await.unwrap().status(), 200);
    n.stop().await;
}
