// Sign in with GitHub or any OpenID Connect provider (Google, Authentik,
// Keycloak, Pocket ID...). Authorization code flow with PKCE. People still
// join through invites; a provider only signs in an account it is linked to.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use axum::{
    extract::{ConnectInfo, Path, Query},
    http::{header, HeaderMap},
    response::{IntoResponse, Redirect, Response},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tracing::warn;

use super::{change, current, lock, now, random_hex, session};

const PENDING_FOR: u64 = 10 * 60;

struct Pending {
    provider: &'static str,
    link: Option<String>,
    verifier: String,
    expires: u64,
}

fn pending() -> std::sync::MutexGuard<'static, HashMap<String, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PENDING
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub struct Provider {
    pub id: &'static str,
    pub name: String,
    client_id: String,
    secret: String,
}

fn provider(id: &str) -> Option<Provider> {
    match id {
        "github" => Some(Provider {
            id: "github",
            name: "GitHub".into(),
            client_id: env("GITHUB_CLIENT_ID")?,
            secret: env("GITHUB_CLIENT_SECRET")?,
        }),
        "oidc" => {
            env("OIDC_ISSUER")?;
            Some(Provider {
                id: "oidc",
                name: env("OIDC_NAME").unwrap_or_else(|| "Single sign-on".into()),
                client_id: env("OIDC_CLIENT_ID")?,
                secret: env("OIDC_CLIENT_SECRET").unwrap_or_default(),
            })
        }
        _ => None,
    }
}

/// Providers set up in the environment, whether or not an admin turned them on.
pub fn configured() -> Vec<Provider> {
    ["oidc", "github"].into_iter().filter_map(provider).collect()
}

/// Providers people can use right now.
pub fn enabled() -> Vec<Provider> {
    let flags = lock().providers.clone();
    configured()
        .into_iter()
        .filter(|p| match p.id {
            "github" => flags.github,
            _ => flags.oidc,
        })
        .collect()
}

fn usable(id: &str) -> Option<Provider> {
    enabled().into_iter().find(|p| p.id == id)
}

fn callback(id: &str) -> String {
    format!("{}/auth/{id}/callback", crate::auth::public_base())
}

struct Endpoints {
    authorize: String,
    token: String,
    userinfo: String,
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent("kOpen")
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_default()
    })
}

async fn endpoints(id: &str) -> Option<&'static Endpoints> {
    static GITHUB: OnceLock<Endpoints> = OnceLock::new();
    static OIDC: OnceCell<Option<Endpoints>> = OnceCell::const_new();

    if id == "github" {
        return Some(GITHUB.get_or_init(|| Endpoints {
            authorize: "https://github.com/login/oauth/authorize".into(),
            token: "https://github.com/login/oauth/access_token".into(),
            userinfo: "https://api.github.com/user".into(),
        }));
    }

    OIDC.get_or_init(|| async {
        let issuer = env("OIDC_ISSUER")?;
        let url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
        let doc: Value = match client().get(&url).send().await {
            Ok(r) => r.json().await.ok()?,
            Err(error) => {
                warn!("oidc discovery failed: {error}");
                return None;
            }
        };
        let get = |k: &str| doc.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Endpoints {
            authorize: get("authorization_endpoint")?,
            token: get("token_endpoint")?,
            userinfo: get("userinfo_endpoint")?,
        })
    })
    .await
    .as_ref()
}

#[derive(Deserialize)]
pub struct StartQuery {
    link: Option<String>,
}

pub async fn start(Path(id): Path<String>, Query(query): Query<StartQuery>) -> Response {
    let Some(p) = usable(&id) else {
        return Redirect::to("/?status=provider").into_response();
    };
    let link = if query.link.is_some() {
        match current() {
            Some(who) => Some(who.id),
            None => return Redirect::to("/").into_response(),
        }
    } else {
        None
    };
    let Some(ends) = endpoints(p.id).await else {
        return Redirect::to("/?status=provider").into_response();
    };

    let state = random_hex(1);
    let verifier = random_hex(2);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    {
        let mut map = pending();
        let t = now();
        map.retain(|_, v| v.expires > t);
        map.insert(state.clone(), Pending { provider: p.id, link, verifier, expires: t + PENDING_FOR });
    }

    let scope = if p.id == "github" { "read:user" } else { "openid profile" };
    let mut url = match reqwest::Url::parse(&ends.authorize) {
        Ok(url) => url,
        Err(_) => return Redirect::to("/?status=provider").into_response(),
    };
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &p.client_id)
        .append_pair("redirect_uri", &callback(p.id))
        .append_pair("scope", scope)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let cookie = session::set_cookie("kopen_oauth", &state, PENDING_FOR);
    ([(header::SET_COOKIE, cookie)], Redirect::to(url.as_str())).into_response()
}

#[derive(Deserialize)]
pub struct Back {
    code: Option<String>,
    state: Option<String>,
}

async fn subject(p: &Provider, ends: &Endpoints, code: &str, verifier: &str) -> Option<String> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", callback(p.id)),
        ("client_id", p.client_id.clone()),
        ("code_verifier", verifier.to_string()),
    ];
    if !p.secret.is_empty() {
        form.push(("client_secret", p.secret.clone()));
    }
    let tokens: Value = client()
        .post(&ends.token)
        .header(header::ACCEPT, "application/json")
        .form(&form)
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let access = tokens.get("access_token")?.as_str()?;

    let me: Value = client()
        .get(&ends.userinfo)
        .bearer_auth(access)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;

    match p.id {
        "github" => me.get("id").and_then(Value::as_u64).map(|id| id.to_string()),
        _ => me.get("sub").and_then(Value::as_str).map(str::to_string),
    }
}

pub async fn finish(
    Path(id): Path<String>,
    Query(back): Query<Back>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let fail = |code: &str| Redirect::to(&format!("/?status={code}")).into_response();

    let (Some(code), Some(state)) = (back.code, back.state) else {
        return fail("provider");
    };
    // The state must also match the cookie set on this browser.
    if !session::cookie_value(&headers, "kopen_oauth").is_some_and(|c| session::equal(&c, &state)) {
        return fail("provider");
    }
    let Some(waiting) = pending().remove(&state).filter(|w| w.expires > now() && w.provider == id) else {
        return fail("provider");
    };
    let Some(p) = usable(&id) else {
        return fail("provider");
    };
    let Some(ends) = endpoints(p.id).await else {
        return fail("provider");
    };
    let Some(subject) = subject(&p, ends, &code, &waiting.verifier).await else {
        return fail("provider");
    };
    let login = format!("{}:{subject}", p.id);
    let clear = [(header::SET_COOKIE, session::clear_cookie("kopen_oauth"))];

    if let Some(user) = waiting.link {
        let taken = lock().users.iter().any(|u| u.logins.contains(&login));
        if taken {
            return (clear, Redirect::to("/store/account?linked=taken")).into_response();
        }
        change(|book| {
            if let Some(u) = book.users.iter_mut().find(|u| u.id == user) {
                u.logins.retain(|l| !l.starts_with(&format!("{}:", p.id)));
                u.logins.push(login);
            }
        });
        return (clear, Redirect::to("/store/account?linked=ok")).into_response();
    }

    let user = lock()
        .users
        .iter()
        .find(|u| !u.disabled && u.logins.contains(&login))
        .cloned();
    match user {
        Some(user) => {
            let ip = session::client_ip(&headers, Some(peer));
            let mut response = super::web::signed_in(&user, &headers, &ip);
            response.headers_mut().append(
                header::SET_COOKIE,
                session::clear_cookie("kopen_oauth").parse().expect("ascii cookie"),
            );
            response
        }
        None => (clear, Redirect::to("/?status=unlinked")).into_response(),
    }
}
