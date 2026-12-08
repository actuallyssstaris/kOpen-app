// Sign-in pages and the JSON API behind the Account and Admin tabs.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
};

use axum::{
    extract::{ConnectInfo, Form, Path, Query},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{info, warn};

use super::{
    by_name, change, current, find, hash, lock, now, oauth, random_hex, session, totp,
    valid_username, verify, Invite, Role, User,
};

const LOGIN: &str = include_str!("login.html");
const LAZY: std::time::Duration = std::time::Duration::from_millis(400);
const CODE_FOR: u64 = 5 * 60;
const INVITE_FOR: u64 = 7 * 24 * 60 * 60;

type State = std::sync::Arc<std::sync::Mutex<crate::library::models::LibraryState>>;

pub fn router() -> Router<State> {
    Router::new()
        .route("/login", post(login))
        .route("/login/code", post(login_code))
        .route("/logout", post(logout))
        .route("/invite/{code}", get(invite_page).post(join))
        .route("/auth/{provider}/start", get(oauth::start))
        .route("/auth/{provider}/callback", get(oauth::finish))
        .route("/api/me", get(me).put(edit_me))
        .route("/api/me/password", post(password))
        .route("/api/me/totp", post(totp_begin).put(totp_confirm))
        .route("/api/me/totp/off", post(totp_off))
        .route("/api/me/recovery", post(new_recovery))
        .route("/api/me/sessions", get(sessions))
        .route("/api/me/sessions/{id}", delete(end_session))
        .route("/api/me/token", post(new_token))
        .route("/api/me/logins/{provider}", delete(unlink))
        .route("/api/admin/users", get(users))
        .route("/api/admin/users/{id}", put(edit_user).delete(remove_user))
        .route("/api/admin/invites", get(invites).post(new_invite))
        .route("/api/admin/invites/{code}", delete(drop_invite))
        .route("/api/admin/providers", get(providers).put(set_providers))
}

// pages

pub(super) fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn notice(status: Option<&str>) -> &'static str {
    match status {
        Some("bad") => "<p class=\"notice\">Wrong username or password.</p>",
        Some("code") => "<p class=\"notice\">That code did not work. Try the next one.</p>",
        Some("slow") => "<p class=\"notice\">Too many tries. Wait 15 minutes and try again.</p>",
        Some("expired") => "<p class=\"notice\">That took too long. Sign in again.</p>",
        Some("provider") => "<p class=\"notice\">Sign-in with that provider failed.</p>",
        Some("unlinked") => "<p class=\"notice\">No kOpen account is linked to that login. Sign in with your password and link it under Account.</p>",
        Some("invite") => "<p class=\"notice\">This invite is not valid any more.</p>",
        Some("taken") => "<p class=\"notice\">That username is taken.</p>",
        Some("sent") => "<p class=\"notice\">If that account has an email address, a reset link is on its way. It works for one hour.</p>",
        Some("reset") => "<p class=\"notice\">Password changed. Sign in with the new one.</p>",
        Some("badlink") => "<p class=\"notice\">That link is not valid any more. Ask for a new one.</p>",
        Some("weak") => "<p class=\"notice\">Use a username of 2-32 lowercase letters or digits and a password of at least 10 characters.</p>",
        _ => "",
    }
}

pub(super) fn page(title: &str, lead: &str, status: Option<&str>, form: &str) -> Html<String> {
    Html(
        LOGIN
            .replace("{{TITLE}}", title)
            .replace("{{LEAD}}", lead)
            .replace("{{NOTICE}}", notice(status))
            .replace("{{FORM}}", form),
    )
}

pub fn login_page(status: Option<&str>, step: Option<&str>) -> Html<String> {
    if step == Some("code") {
        return page(
            "Two-step check",
            "Enter the 6-digit code from your authenticator app, or one of your recovery codes.",
            status,
            r#"<form method="post" action="/login/code">
      <label class="field"><span>Code</span>
        <input name="code" autocomplete="one-time-code" autocapitalize="none" required autofocus></label>
      <button class="btn primary block">Verify</button>
    </form>"#,
        );
    }

    let buttons: String = oauth::enabled()
        .iter()
        .map(|p| format!("<a class=\"btn block\" href=\"/auth/{}/start\">Continue with {}</a>", p.id, esc(&p.name)))
        .collect();
    let others = if buttons.is_empty() {
        String::new()
    } else {
        format!("<p class=\"or\"><span>or</span></p>{buttons}")
    };

    let forgot = if super::mail::enabled() {
        "<p class=\"small\"><a href=\"/forgot\">Forgot your password?</a></p>"
    } else {
        ""
    };

    page(
        "Sign in",
        "Welcome back.",
        status,
        &format!(
            r#"<form method="post" action="/login">
      <label class="field"><span>Username</span>
        <input name="username" autocomplete="username" autocapitalize="none" required autofocus></label>
      <label class="field"><span>Password</span>
        <input type="password" name="password" autocomplete="current-password" required></label>
      <button class="btn primary block">Sign in</button>
    </form>{forgot}{others}"#
        ),
    )
}

// sign-in

struct Ticket {
    user: String,
    expires: u64,
    tries: u32,
}

fn tickets() -> std::sync::MutexGuard<'static, HashMap<String, Ticket>> {
    static T: OnceLock<Mutex<HashMap<String, Ticket>>> = OnceLock::new();
    T.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

/// Password or provider checked; ask for the 2FA code or start the session.
pub fn signed_in(user: &User, headers: &HeaderMap, ip: &str) -> Response {
    if user.totp.is_some() {
        let ticket = random_hex(2);
        let mut map = tickets();
        let t = now();
        map.retain(|_, v| v.expires > t);
        map.insert(ticket.clone(), Ticket { user: user.id.clone(), expires: t + CODE_FOR, tries: 0 });
        let cookie = session::set_cookie("kopen_code", &ticket, CODE_FOR);
        return ([(header::SET_COOKIE, cookie)], Redirect::to("/?step=code")).into_response();
    }

    info!("{} signed in", user.username);
    let cookie = session::start(&user.id, headers, ip);
    ([(header::SET_COOKIE, cookie)], Redirect::to("/store")).into_response()
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

async fn login(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<Credentials>,
) -> Response {
    let ip = session::client_ip(&headers, Some(peer));
    let name = form.username.trim().to_lowercase();

    if session::throttled(&ip, &name) {
        return Redirect::to("/?status=slow").into_response();
    }

    let user = by_name(&name).filter(|u| !u.disabled && !u.hash.is_empty());
    let password = form.password;
    let checked = match user {
        Some(user) => {
            let stored = user.hash.clone();
            let ok = tokio::task::spawn_blocking(move || verify(&password, &stored)).await.unwrap_or(false);
            ok.then_some(user)
        }
        None => {
            // Same work for unknown names, so timing says nothing.
            let _ = tokio::task::spawn_blocking(move || hash(&password)).await;
            None
        }
    };

    match checked {
        Some(user) => {
            session::succeeded(&name);
            signed_in(&user, &headers, &ip)
        }
        None => {
            session::failed(&ip, &name);
            warn!("failed sign-in for {name:?} from {ip}");
            super::events::audit("failed sign-in", &format!("{name} from {ip}"));
            tokio::time::sleep(LAZY).await;
            Redirect::to("/?status=bad").into_response()
        }
    }
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

async fn login_code(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<Code>,
) -> Response {
    let ip = session::client_ip(&headers, Some(peer));
    let Some(ticket) = session::cookie_value(&headers, "kopen_code") else {
        return Redirect::to("/?status=expired").into_response();
    };
    let user_id = {
        let mut map = tickets();
        match map.get_mut(&ticket) {
            Some(t) if t.expires > now() && t.tries < 5 => {
                t.tries += 1;
                t.user.clone()
            }
            _ => {
                map.remove(&ticket);
                return Redirect::to("/?status=expired").into_response();
            }
        }
    };
    let Some(user) = find(&user_id).filter(|u| !u.disabled) else {
        return Redirect::to("/?status=expired").into_response();
    };

    let by_app = user.totp.as_deref().is_some_and(|s| totp::check(s, &form.code, now()));
    if !by_app && !use_recovery(&user.id, &form.code) {
        tokio::time::sleep(LAZY).await;
        return Redirect::to("/?step=code&status=code").into_response();
    }

    tickets().remove(&ticket);
    info!("{} signed in with 2FA", user.username);
    let mut response = (
        [(header::SET_COOKIE, session::start(&user.id, &headers, &ip))],
        Redirect::to("/store"),
    )
        .into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, session::clear_cookie("kopen_code").parse().expect("ascii"));
    response
}

/// Spends a recovery code if it matches one.
fn use_recovery(user: &str, code: &str) -> bool {
    let wanted = totp::digest(code);
    change(|book| {
        let Some(u) = book.users.iter_mut().find(|u| u.id == user) else {
            return false;
        };
        let before = u.recovery.len();
        u.recovery.retain(|h| !session::equal(h, &wanted));
        before != u.recovery.len()
    })
}

async fn logout(headers: HeaderMap) -> Response {
    session::end(&headers);
    ([(header::SET_COOKIE, session::clear_cookie(session::COOKIE))], Redirect::to("/")).into_response()
}

// invites

fn live_invite(code: &str) -> Option<Invite> {
    lock().invites.iter().find(|i| session::equal(&i.code, code) && i.expires > now()).cloned()
}

#[derive(Deserialize)]
struct StatusQuery {
    status: Option<String>,
}

async fn invite_page(Path(code): Path<String>, Query(q): Query<StatusQuery>) -> Response {
    if live_invite(&code).is_none() {
        return Redirect::to("/?status=invite").into_response();
    }
    page(
        "Join kOpen",
        "Pick a username and password. You can turn on 2FA after.",
        q.status.as_deref(),
        &format!(
            r#"<form method="post" action="/invite/{}">
      <label class="field"><span>Username</span>
        <input name="username" autocomplete="username" autocapitalize="none" pattern="[a-z0-9._\-]{{2,32}}" required autofocus></label>
      <label class="field"><span>Password</span>
        <input type="password" name="password" autocomplete="new-password" minlength="10" required></label>
      <button class="btn primary block">Create account</button>
    </form>"#,
            esc(&code)
        ),
    )
    .into_response()
}

async fn join(
    Path(code): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<Credentials>,
) -> Response {
    let back = |s: &str| Redirect::to(&format!("/invite/{code}?status={s}")).into_response();
    let name = form.username.trim().to_lowercase();
    if !valid_username(&name) || form.password.chars().count() < 10 {
        return back("weak");
    }
    let password = form.password;
    let Some(hashed) = tokio::task::spawn_blocking(move || hash(&password)).await.ok().flatten() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };

    let made = change(|book| {
        let at = book.invites.iter().position(|i| session::equal(&i.code, &code) && i.expires > now())?;
        if book.users.iter().any(|u| u.username == name) {
            return Some(Err(()));
        }
        let invite = book.invites.remove(at);
        let user = User {
            id: random_hex(1),
            username: name.clone(),
            display: name.clone(),
            role: invite.role,
            hash: hashed,
            totp: None,
            recovery: Vec::new(),
            token: random_hex(1),
            disabled: false,
            logins: Vec::new(),
            legacy: false,
            quota_mb: None,
            email: None,
            created: now(),
        };
        book.users.push(user.clone());
        Some(Ok(user))
    });

    match made {
        None => Redirect::to("/?status=invite").into_response(),
        Some(Err(())) => back("taken"),
        Some(Ok(user)) => {
            info!("{} joined", user.username);
            super::events::audit("joined", &user.username);
            let ip = session::client_ip(&headers, Some(peer));
            signed_in(&user, &headers, &ip)
        }
    }
}

// account API

fn me_user() -> Result<User, Response> {
    current()
        .and_then(|w| find(&w.id))
        .ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())
}

fn admin() -> Result<User, Response> {
    let user = me_user()?;
    if user.role != Role::Admin {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    Ok(user)
}

fn sync_url(user: &User) -> String {
    format!("{}/{}/kobo", crate::auth::public_base(), user.token)
}

fn public(user: &User) -> Value {
    json!({
        "id": user.id,
        "username": user.username,
        "display": user.display,
        "role": user.role,
        "disabled": user.disabled,
        "totp": user.totp.is_some(),
        "recovery_left": user.recovery.len(),
        "logins": user.logins.iter().filter_map(|l| l.split(':').next()).collect::<Vec<_>>(),
        "created": user.created,
        "email": user.email,
        "quota_mb": user.quota_mb,
        "used_mb": crate::library::owners::used_by(&user.id) / 1_048_576,
    })
}

async fn me() -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut out = public(&user);
    out["sync"] = json!(sync_url(&user));
    out["mail"] = json!(super::mail::enabled());
    out["providers"] = json!(oauth::enabled()
        .iter()
        .map(|p| json!({ "id": p.id, "name": p.name }))
        .collect::<Vec<_>>());
    Json(out).into_response()
}

#[derive(Deserialize)]
struct Display {
    display: Option<String>,
    email: Option<String>,
}

async fn edit_me(Json(body): Json<Display>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let display: Option<String> = body
        .display
        .map(|d| d.trim().chars().filter(|c| !c.is_control()).take(60).collect());
    let email = match body.email.map(|e| e.trim().to_string()) {
        Some(e) if e.is_empty() => Some(None),
        Some(e) if super::mail::looks_like_email(&e) => Some(Some(e)),
        Some(_) => return (StatusCode::BAD_REQUEST, "That email address does not look right.").into_response(),
        None => None,
    };
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            if let Some(d) = display {
                u.display = d;
            }
            if let Some(e) = email {
                u.email = e;
            }
        }
    });
    StatusCode::NO_CONTENT.into_response()
}

async fn check_password(user: &User, password: String) -> bool {
    let stored = user.hash.clone();
    if stored.is_empty() {
        return false;
    }
    tokio::task::spawn_blocking(move || verify(&password, &stored)).await.unwrap_or(false)
}

#[derive(Deserialize)]
struct NewPassword {
    current: String,
    new: String,
}

async fn password(headers: HeaderMap, Json(body): Json<NewPassword>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if body.new.chars().count() < 10 {
        return (StatusCode::BAD_REQUEST, "Use at least 10 characters.").into_response();
    }
    if !check_password(&user, body.current).await {
        tokio::time::sleep(LAZY).await;
        return (StatusCode::FORBIDDEN, "Current password is wrong.").into_response();
    }
    let new = body.new;
    let Some(hashed) = tokio::task::spawn_blocking(move || hash(&new)).await.ok().flatten() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.hash = hashed;
        }
    });
    let keep = session::current_id(&headers);
    session::revoke_all(&user.id, keep.as_deref());
    StatusCode::NO_CONTENT.into_response()
}

fn pending_secrets() -> std::sync::MutexGuard<'static, HashMap<String, (String, u64)>> {
    static P: OnceLock<Mutex<HashMap<String, (String, u64)>>> = OnceLock::new();
    P.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

async fn totp_begin() -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let secret = totp::new_secret();
    pending_secrets().insert(user.id.clone(), (secret.clone(), now() + 15 * 60));
    let uri = totp::uri(&secret, &user.username);
    Json(json!({ "secret": secret, "qr": totp::qr_svg(&uri), "uri": uri })).into_response()
}

async fn totp_confirm(Json(body): Json<Code>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some((secret, until)) = pending_secrets().get(&user.id).cloned() else {
        return (StatusCode::BAD_REQUEST, "Start again.").into_response();
    };
    if until < now() || !totp::check(&secret, &body.code, now()) {
        return (StatusCode::BAD_REQUEST, "That code did not match.").into_response();
    }
    pending_secrets().remove(&user.id);
    let (codes, hashes) = totp::recovery_codes();
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.totp = Some(secret);
            u.recovery = hashes;
        }
    });
    Json(json!({ "recovery": codes })).into_response()
}

#[derive(Deserialize)]
struct Confirm {
    password: String,
}

async fn totp_off(Json(body): Json<Confirm>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !check_password(&user, body.password).await {
        return (StatusCode::FORBIDDEN, "Password is wrong.").into_response();
    }
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.totp = None;
            u.recovery.clear();
        }
    });
    StatusCode::NO_CONTENT.into_response()
}

async fn new_recovery(Json(body): Json<Confirm>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if user.totp.is_none() {
        return (StatusCode::BAD_REQUEST, "Turn on two-step sign-in first.").into_response();
    }
    if !check_password(&user, body.password).await {
        return (StatusCode::FORBIDDEN, "Password is wrong.").into_response();
    }
    let (codes, hashes) = totp::recovery_codes();
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.recovery = hashes;
        }
    });
    Json(json!({ "recovery": codes })).into_response()
}

async fn sessions(headers: HeaderMap) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let this = session::current_id(&headers);
    let list: Vec<Value> = session::list(&user.id)
        .into_iter()
        .map(|s| {
            json!({
                "id": s.id, "created": s.created, "seen": s.seen, "ip": s.ip,
                "agent": s.agent, "current": Some(&s.id) == this.as_ref(),
            })
        })
        .collect();
    Json(list).into_response()
}

async fn end_session(Path(id): Path<String>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if session::revoke(&user.id, &id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn new_token(Json(body): Json<Confirm>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !check_password(&user, body.password).await {
        return (StatusCode::FORBIDDEN, "Password is wrong.").into_response();
    }
    let token = random_hex(1);
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.token = token.clone();
        }
    });
    Json(json!({ "sync": format!("{}/{token}/kobo", crate::auth::public_base()) })).into_response()
}

async fn unlink(Path(provider): Path<String>) -> Response {
    let user = match me_user() {
        Ok(u) => u,
        Err(r) => return r,
    };
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user.id) {
            u.logins.retain(|l| !l.starts_with(&format!("{provider}:")));
        }
    });
    StatusCode::NO_CONTENT.into_response()
}

// admin API

async fn users() -> Response {
    if let Err(r) = admin() {
        return r;
    }
    let list: Vec<Value> = lock().users.iter().map(public).collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
struct UserEdit {
    role: Option<Role>,
    disabled: Option<bool>,
    password: Option<String>,
    /// Megabytes; a negative number means "use the default".
    quota_mb: Option<i64>,
}

fn admins_left(book: &super::Book, without: &str) -> usize {
    book.users
        .iter()
        .filter(|u| u.id != without && u.role == Role::Admin && !u.disabled)
        .count()
}

async fn edit_user(Path(id): Path<String>, Json(body): Json<UserEdit>) -> Response {
    if let Err(r) = admin() {
        return r;
    }
    let hashed = match body.password {
        Some(p) if p.chars().count() < 10 => {
            return (StatusCode::BAD_REQUEST, "Use at least 10 characters.").into_response()
        }
        Some(p) => tokio::task::spawn_blocking(move || hash(&p)).await.ok().flatten(),
        None => None,
    };
    let hashed_set = hashed.is_some();
    let demotes = body.role == Some(Role::Member) || body.disabled == Some(true);

    let mut parts = vec![id.clone()];
    if let Some(r) = &body.role {
        parts.push(format!("role {r:?}").to_lowercase());
    }
    if let Some(d) = body.disabled {
        parts.push(if d { "disabled" } else { "enabled" }.into());
    }
    if let Some(mb) = body.quota_mb {
        parts.push(if mb < 0 { "storage: default".into() } else { format!("storage: {mb} MB") });
    }
    if hashed_set {
        parts.push("password reset".into());
    }
    let what = parts.join(", ");
    let result = change(|book| {
        if demotes && admins_left(book, &id) == 0 {
            return Err((StatusCode::CONFLICT, "Keep at least one admin."));
        }
        let user = book.users.iter_mut().find(|u| u.id == id).ok_or((StatusCode::NOT_FOUND, "No such user."))?;
        if let Some(role) = body.role {
            user.role = role;
        }
        if let Some(disabled) = body.disabled {
            user.disabled = disabled;
        }
        if let Some(mb) = body.quota_mb {
            user.quota_mb = u64::try_from(mb).ok();
        }
        if let Some(h) = hashed {
            user.hash = h;
            user.totp = None;
            user.recovery.clear();
        }
        Ok(())
    });

    match result {
        Ok(()) => {
            super::events::audit("changed user", &what);
            if body.disabled == Some(true) {
                session::revoke_all(&id, None);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => e.into_response(),
    }
}

async fn remove_user(Path(id): Path<String>) -> Response {
    let me = match admin() {
        Ok(u) => u,
        Err(r) => return r,
    };
    if me.id == id {
        return (StatusCode::CONFLICT, "You cannot delete yourself.").into_response();
    }
    let removed = change(|book| {
        let at = book.users.iter().position(|u| u.id == id)?;
        if book.users[at].legacy {
            return None;
        }
        Some(book.users.remove(at))
    });
    let Some(user) = removed else {
        return (StatusCode::CONFLICT, "That user cannot be deleted.").into_response();
    };
    session::revoke_all(&user.id, None);
    super::forget(&user.id);
    info!("deleted user {}", user.username);
    super::events::audit("deleted user", &user.username);
    StatusCode::NO_CONTENT.into_response()
}

async fn invites() -> Response {
    if let Err(r) = admin() {
        return r;
    }
    let t = now();
    let list: Vec<Value> = lock()
        .invites
        .iter()
        .filter(|i| i.expires > t)
        .map(|i| json!({ "code": i.code, "role": i.role, "expires": i.expires, "url": format!("{}/invite/{}", crate::auth::public_base(), i.code) }))
        .collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
struct NewInvite {
    role: Option<Role>,
    email: Option<String>,
}

async fn new_invite(Json(body): Json<NewInvite>) -> Response {
    let me = match admin() {
        Ok(u) => u,
        Err(r) => return r,
    };
    let invite = Invite {
        code: random_hex(1),
        role: body.role.unwrap_or(Role::Member),
        expires: now() + INVITE_FOR,
        by: me.id,
    };
    let url = format!("{}/invite/{}", crate::auth::public_base(), invite.code);
    super::events::audit("invite", &format!("{:?}", invite.role));
    let mailed = match body.email.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        Some(to) if super::mail::looks_like_email(to) => {
            let text = format!(
                "Hello,

You are invited to a kOpen library. Open this link within 7 days to make your account:

{url}
"
            );
            super::mail::send(to, "You are invited to kOpen", &text).await
        }
        Some(_) => return (StatusCode::BAD_REQUEST, "That email address does not look right.").into_response(),
        None => false,
    };
    change(|book| {
        let t = now();
        book.invites.retain(|i| i.expires > t);
        book.invites.push(invite);
    });
    Json(json!({ "url": url, "mailed": mailed })).into_response()
}

async fn drop_invite(Path(code): Path<String>) -> Response {
    if let Err(r) = admin() {
        return r;
    }
    change(|book| book.invites.retain(|i| i.code != code));
    super::events::audit("revoked invite", "");
    StatusCode::NO_CONTENT.into_response()
}

async fn providers() -> Response {
    if let Err(r) = admin() {
        return r;
    }
    let flags = lock().providers.clone();
    let list: Vec<Value> = oauth::configured()
        .iter()
        .map(|p| {
            let on = if p.id == "github" { flags.github } else { flags.oidc };
            json!({ "id": p.id, "name": p.name, "enabled": on, "callback": format!("{}/auth/{}/callback", crate::auth::public_base(), p.id) })
        })
        .collect();
    Json(list).into_response()
}

async fn set_providers(Json(body): Json<super::Providers>) -> Response {
    if let Err(r) = admin() {
        return r;
    }
    super::events::audit("sign-in providers", &format!("oidc {}, github {}", body.oidc, body.github));
    change(|book| book.providers = body);
    StatusCode::NO_CONTENT.into_response()
}
