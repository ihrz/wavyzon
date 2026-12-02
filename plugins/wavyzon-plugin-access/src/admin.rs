//! The admin center: a static page (`/v4/admin-center`, served by the node on
//! its own port) and the JSON API it calls (`/v4/admin/*`; the plugin's gate
//! lets only the admin token through). A magic link
//! (`/v4/admin-center/claim/<code>`) opens the same page, which spends the
//! code on `POST /v4/claim/<code>` and shows the user its new token.
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use wavyzon_plugin::ClientIp;
use wavyzon_plugin::axum::body::Bytes;
use wavyzon_plugin::axum::extract::{Extension, Path, State};
use wavyzon_plugin::axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use wavyzon_plugin::axum::response::{Html, IntoResponse, Response};
use wavyzon_plugin::axum::routing::{delete, get, patch, post};
use wavyzon_plugin::axum::{Json, Router};

use crate::Shared;
use crate::access::{AccessError, Scopes, User};
use crate::rule::Action;

const PAGE: &str = include_str!("admin_center.html");

/// Routes reached without any token (the page, and spending a magic link).
pub fn is_public(path: &str) -> bool {
    path == "/v4/admin-center" || path.starts_with("/v4/admin-center/") || path.starts_with("/v4/claim/")
}

/// Routes that need the admin token.
pub fn is_admin(path: &str) -> bool {
    path.starts_with("/v4/admin/")
}

type St = State<Arc<Shared>>;

pub fn routes(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/v4/admin-center", get(page))
        .route("/v4/admin-center/claim/{code}", get(page))
        .route("/v4/claim/{code}", post(claim))
        .route("/v4/admin/overview", get(overview))
        .route("/v4/admin/users", post(create_user))
        .route("/v4/admin/users/{id}", patch(update_user).delete(delete_user))
        .route("/v4/admin/users/{id}/token", post(rotate_token))
        .route("/v4/admin/users/{id}/link", post(magic_link))
        .route("/v4/admin/blocks", post(block_ip))
        .route("/v4/admin/blocks/{id}", delete(unblock))
        .with_state(shared)
}

/// The node's error shape (`status`, `error`, `message`).
fn error(status: StatusCode, message: impl Into<String>) -> Response {
    let body = json!({
        "status": status.as_u16(),
        "error": status.canonical_reason().unwrap_or(""),
        "message": message.into(),
    });
    (status, Json(body)).into_response()
}

fn err(e: AccessError) -> Response {
    match e {
        AccessError::BadRequest(m) => error(StatusCode::BAD_REQUEST, m),
        AccessError::NotFound => error(StatusCode::NOT_FOUND, "not found"),
        AccessError::Conflict(m) => error(StatusCode::CONFLICT, m),
        AccessError::Storage(m) => {
            tracing::error!(error = %m, "access: the database refused a change");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the access database refused the change",
            )
        }
    }
}

/// A JSON body; a malformed one is a 400 (through [`err`]).
fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, AccessError> {
    serde_json::from_slice(body).map_err(|e| AccessError::BadRequest(e.to_string()))
}

async fn page() -> Response {
    let mut res = Html(PAGE).into_response();
    let h = res.headers_mut();
    // Inline style and script only, talking to this node; never framed, never
    // cached, and the claim code in the URL is never sent as a referrer.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; \
             img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

/// A magic link spent: the user's new token, shown once (its old token and
/// sessions stop). A wrong, used or expired code counts for fail2ban.
async fn claim(
    State(s): St,
    ip: Option<Extension<ClientIp>>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Response {
    match s.access.claim(&code) {
        Ok(Some((id, name, token))) => {
            s.close_owner(&id);
            Json(json!({ "name": name, "token": token })).into_response()
        }
        Ok(None) => {
            // Behind a trusted proxy, the client it forwards (never the proxy).
            s.access.fail(s.client(ip.map(|Extension(c)| c.0), &headers));
            error(StatusCode::NOT_FOUND, "this link is invalid, already used or expired")
        }
        Err(e) => err(e),
    }
}

fn view(u: &User, counts: &HashMap<String, (usize, usize)>) -> Value {
    let (sessions, players) = counts.get(&u.id).copied().unwrap_or_default();
    json!({
        "id": u.id,
        "name": u.name,
        "enabled": u.enabled,
        "scopes": u.scopes.names(),
        "createdAt": u.created_at,
        "updatedAt": u.updated_at,
        "sessions": sessions,
        "players": players,
    })
}

async fn overview(State(s): St) -> Response {
    let counts = s.counts();
    let users: Vec<Value> = s.access.users().iter().map(|u| view(u, &counts)).collect();
    let (main_sessions, main_players) = counts.get("").copied().unwrap_or_default();
    let fail2ban = s
        .access
        .rule()
        .map(|r| json!({ "tries": r.tries, "windowSeconds": r.window.as_secs(), "action": r.action.as_str() }));
    Json(json!({
        "users": users,
        "main": { "sessions": main_sessions, "players": main_players },
        "blocks": s.access.blocks(),
        "fail2ban": fail2ban,
        "scopes": Scopes::ALL.names(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct NewUser {
    name: String,
    scopes: Option<Vec<String>>,
}

fn scopes(names: Option<&Vec<String>>) -> Result<Option<Scopes>, AccessError> {
    names
        .map(|n| Scopes::parse(n.iter().map(String::as_str)))
        .transpose()
        .map_err(AccessError::BadRequest)
}

async fn create_user(State(s): St, body: Bytes) -> Response {
    let b: NewUser = match parse(&body) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    let picked = match scopes(b.scopes.as_ref()) {
        Ok(p) => p.unwrap_or(Scopes::DEFAULT),
        Err(e) => return err(e),
    };
    match s.access.create_user(&b.name, picked) {
        Ok((u, token)) => {
            let user = view(&u, &s.counts());
            (StatusCode::CREATED, Json(json!({ "user": user, "token": token }))).into_response()
        }
        Err(e) => err(e),
    }
}

#[derive(Deserialize)]
struct UserPatch {
    name: Option<String>,
    enabled: Option<bool>,
    scopes: Option<Vec<String>>,
}

async fn update_user(State(s): St, Path(id): Path<String>, body: Bytes) -> Response {
    let b: UserPatch = match parse(&body) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    let picked = match scopes(b.scopes.as_ref()) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    match s.access.update_user(&id, b.name.as_deref(), b.enabled, picked) {
        Ok(u) => {
            // Turned off: its open sessions end now, not at its next connection.
            if !u.enabled {
                s.close_owner(&u.id);
            }
            Json(json!({ "user": view(&u, &s.counts()) })).into_response()
        }
        Err(e) => err(e),
    }
}

async fn delete_user(State(s): St, Path(id): Path<String>) -> Response {
    match s.access.delete_user(&id) {
        Ok(()) => {
            s.close_owner(&id);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => err(e),
    }
}

/// A new token; the old one stops at once and the user's sessions are closed
/// (a rotation is usually a leak).
async fn rotate_token(State(s): St, Path(id): Path<String>) -> Response {
    match s.access.rotate_token(&id) {
        Ok(token) => {
            s.close_owner(&id);
            Json(json!({ "token": token })).into_response()
        }
        Err(e) => err(e),
    }
}

async fn magic_link(State(s): St, Path(id): Path<String>) -> Response {
    match s.access.magic_link(&id) {
        Ok((code, expires)) => Json(json!({
            "code": code,
            "path": format!("/v4/admin-center/claim/{code}"),
            "expiresAt": expires,
        }))
        .into_response(),
        Err(e) => err(e),
    }
}

#[derive(Deserialize)]
struct NewBlock {
    ip: String,
    action: Option<String>,
}

async fn block_ip(State(s): St, body: Bytes) -> Response {
    let b: NewBlock = match parse(&body) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    let Ok(ip) = b.ip.trim().parse::<IpAddr>() else {
        return error(StatusCode::BAD_REQUEST, format!("{:?} is not an IP address", b.ip));
    };
    if s.proxies.trusts(ip) {
        return error(
            StatusCode::BAD_REQUEST,
            "this address is a trusted proxy (WAVYZON_PLUGIN_ACCESS_TRUSTED_PROXIES): blocking it would cut everyone off",
        );
    }
    // IGNORE is fail2ban's own: it lasts one window of the rule.
    let action = match b.action.as_deref().map(Action::parse) {
        None => Action::Block,
        Some(Some(a)) if a != Action::Ignore => a,
        _ => return error(StatusCode::BAD_REQUEST, "action must be BLOCK or IGNORE_BLOCK"),
    };
    match s.access.block(ip, action) {
        Ok(()) => (StatusCode::CREATED, Json(s.access.blocks())).into_response(),
        Err(e) => err(e),
    }
}

async fn unblock(State(s): St, Path(id): Path<String>) -> Response {
    match s.access.unblock(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err(e),
    }
}
