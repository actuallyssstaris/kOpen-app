// Password reset by email. A link works once, for one hour. Asking for a
// link says the same thing whether or not the account exists.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, MutexGuard, OnceLock},
};

use axum::{
    extract::{ConnectInfo, Form, Path, Query},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
    Router,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::info;

use super::{change, hash, lock, mail, now, random_hex, session, web::page};

const VALID_FOR: u64 = 60 * 60;
const AGAIN_AFTER: u64 = 5 * 60;

struct Link {
    user: String,
    expires: u64,
}

fn links() -> MutexGuard<'static, HashMap<String, Link>> {
    static LINKS: OnceLock<Mutex<HashMap<String, Link>>> = OnceLock::new();
    LINKS.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

/// Last time each user was sent a link, so nobody can flood an inbox.
fn last_sent() -> MutexGuard<'static, HashMap<String, u64>> {
    static SENT: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    SENT.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

fn digest(code: &str) -> String {
    hex(&Sha256::digest(code.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/forgot", get(forgot_page).post(forgot))
        .route("/reset/{code}", get(reset_page).post(reset))
}

#[derive(Deserialize)]
struct StatusQuery {
    status: Option<String>,
}

async fn forgot_page(Query(q): Query<StatusQuery>) -> Response {
    if !mail::enabled() {
        return Redirect::to("/").into_response();
    }
    page(
        "Reset password",
        "Enter your username or email address. We'll send a link to set a new password.",
        q.status.as_deref(),
        r#"<form method="post" action="/forgot">
      <label class="field"><span>Username or email</span>
        <input name="who" autocomplete="username" autocapitalize="none" required autofocus></label>
      <button class="btn primary block">Send link</button>
    </form>
    <p class="small"><a href="/">Back to sign in</a></p>"#,
    )
    .into_response()
}

#[derive(Deserialize)]
struct ForgotForm {
    who: String,
}

async fn forgot(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<ForgotForm>,
) -> Response {
    let ip = session::client_ip(&headers, Some(peer));
    let who = form.who.trim().to_lowercase();
    let answer = Redirect::to("/?status=sent").into_response();

    if !mail::enabled() || session::throttled(&ip, &format!("reset:{ip}")) {
        return answer;
    }
    session::failed(&ip, &format!("reset:{ip}"));

    let user = lock()
        .users
        .iter()
        .find(|u| {
            !u.disabled
                && (u.username == who || u.email.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&who)))
        })
        .cloned();
    let Some(user) = user else {
        return answer;
    };
    let Some(email) = user.email.clone() else {
        return answer;
    };

    let t = now();
    {
        let mut sent = last_sent();
        if sent.get(&user.id).is_some_and(|at| t < at + AGAIN_AFTER) {
            return answer;
        }
        sent.insert(user.id.clone(), t);
    }

    let code = random_hex(1);
    {
        let mut all = links();
        all.retain(|_, l| l.expires > t && l.user != user.id);
        all.insert(digest(&code), Link { user: user.id.clone(), expires: t + VALID_FOR });
    }

    let link = format!("{}/reset/{code}", crate::auth::public_base());
    let body = format!(
        "Hello {},\n\nSomeone asked to reset the password of your kOpen account ({}).\n\
         To pick a new password, open this link within the hour:\n\n{link}\n\n\
         If it was not you, ignore this mail. Your password stays the same.\n",
        if user.display.is_empty() { &user.username } else { &user.display },
        user.username,
    );
    let to = email.clone();
    tokio::spawn(async move {
        if mail::send(&to, "Reset your kOpen password", &body).await {
            info!("reset link sent");
        }
    });
    super::events::audit("reset link asked", &format!("{} from {ip}", user.username));
    answer
}

fn live(code: &str) -> Option<String> {
    let t = now();
    links().get(&digest(code)).filter(|l| l.expires > t).map(|l| l.user.clone())
}

async fn reset_page(Path(code): Path<String>, Query(q): Query<StatusQuery>) -> Response {
    if live(&code).is_none() {
        return Redirect::to("/?status=badlink").into_response();
    }
    let form = format!(
        r#"<form method="post" action="/reset/{code}">
      <label class="field"><span>New password</span>
        <input type="password" name="password" minlength="10" autocomplete="new-password" required autofocus></label>
      <button class="btn primary block">Save password</button>
    </form>"#,
        code = super::web::esc(&code),
    );
    page("New password", "At least 10 characters.", q.status.as_deref(), &form).into_response()
}

#[derive(Deserialize)]
struct ResetForm {
    password: String,
}

async fn reset(Path(code): Path<String>, Form(form): Form<ResetForm>) -> Response {
    let Some(user) = live(&code) else {
        return Redirect::to("/?status=badlink").into_response();
    };
    if form.password.chars().count() < 10 {
        return Redirect::to(&format!("/reset/{code}?status=weak")).into_response();
    }
    let password = form.password;
    let Some(hashed) = tokio::task::spawn_blocking(move || hash(&password)).await.ok().flatten() else {
        return Html("Something went wrong.").into_response();
    };
    links().remove(&digest(&code));
    change(|book| {
        if let Some(u) = book.users.iter_mut().find(|u| u.id == user) {
            u.hash = hashed;
        }
    });
    session::revoke_all(&user, None);
    super::events::audit("password reset by email", &user);
    Redirect::to("/?status=reset").into_response()
}
