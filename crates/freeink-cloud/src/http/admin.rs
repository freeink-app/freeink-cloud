//! The page for the administrator, at `/admin`. It is there only while it has a password.
//!
//! Every request has the password in a header, which no other page can make a browser send. So
//! there are no cookies and nothing to keep.

use super::{Answer, App, FIRST_MESSAGE, Message, NOTHING, Stranger, answer, token, work};
use crate::accounts::Row;
use crate::{Cloud, Fault, RESERVE, backup};
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Request, State};
use axum::http::{HeaderMap, HeaderValue, header, request::Parts};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use freeink_sync::wire::{Problem, Registration};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// Nothing comes from elsewhere, and no other page may show this one.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; img-src data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

pub(super) fn routes(cloud: &Arc<Cloud>) -> Router<Arc<Cloud>> {
    let file = |kind: &'static str, text: &'static str| {
        get(async move |_: Stranger| ([(header::CONTENT_TYPE, kind)], text))
    };
    let page = include_str!("admin/page.html");
    let script = include_str!("admin/page.js");
    let style = include_str!("admin/page.css");
    Router::new()
        .route("/admin", file("text/html; charset=utf-8", page))
        .route(
            "/admin/page.js",
            file("text/javascript; charset=utf-8", script),
        )
        .route("/admin/page.css", file("text/css; charset=utf-8", style))
        .route("/admin/state", get(state))
        .route("/admin/invite", post(invite))
        .route("/admin/uninvite", post(uninvite))
        .route("/admin/quota", post(quota))
        .route("/admin/delete", post(delete))
        .route("/admin/unlink", post(unlink))
        .layer(DefaultBodyLimit::max(FIRST_MESSAGE))
        .layer(middleware::map_response(async |page| safe(page, POLICY)))
        .layer(middleware::from_fn_with_state(cloud.clone(), only_if_on))
}

/// Without a password nobody can tell this server from one that has no such page.
async fn only_if_on(State(cloud): App, request: Request, next: Next) -> Result<Response, Fault> {
    if work(cloud.clone(), |c| c.has_admin_page()).await? {
        return Ok(next.run(request).await);
    }
    let (mut parts, _) = request.into_parts();
    Stranger::from_request_parts(&mut parts, &cloud).await?;
    Err(NOTHING)
}

/// For a page that must not load or tell anything.
pub(super) fn safe(mut response: Response, policy: &'static str) -> Response {
    let add = |headers: &mut HeaderMap, name, value| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    let headers = response.headers_mut();
    add(headers, header::CONTENT_SECURITY_POLICY, policy);
    add(headers, header::CACHE_CONTROL, "no-store");
    add(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    add(headers, header::REFERRER_POLICY, "no-referrer");
    response
}

/// Somebody who knows the password.
struct Admin;

impl FromRequestParts<Arc<Cloud>> for Admin {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, cloud: &Arc<Cloud>) -> Result<Self, Fault> {
        let password = token(parts).unwrap_or_default();
        if work(cloud.clone(), move |c| c.is_admin(&password)).await? {
            return Ok(Self);
        }
        Stranger::from_request_parts(parts, cloud).await?; // who may guess only now and then
        Err(Fault::Say(Problem::SignIn, "Incorrect password"))
    }
}

#[derive(Serialize)]
struct Now {
    version: &'static str,
    registration: Registration,
    now: i64,
    since: i64,
    /// What somebody has to do something about.
    problems: Vec<String>,
    backup_to: Option<String>,
    /// The last one that lacks nothing.
    backup_at: Option<i64>,
    /// Devices that are connected.
    waiting: usize,
    /// Bytes that all accounts may take, and that the disk has for them.
    room: Option<[u64; 2]>,
    /// Of a new account.
    quota: u64,
    accounts: Vec<Row>,
    /// Their names, and how many days they are good.
    invites: Vec<(String, i64)>,
    /// Route, status, how many, and seconds for all of them.
    requests: Vec<(String, u16, u64, f64)>,
}

async fn state(State(cloud): App, _: Admin) -> Answer {
    answer(cloud, |c| {
        let room = c.db.read(|tx| c.room(tx))?;
        let mut problems = Vec::new();
        if c.has_less_than(RESERVE) {
            problems.push("Disk is almost full. New uploads are paused".into());
        }
        problems.extend(backup::is_late(&c.config, &c.db)?);
        if room.as_ref().is_some_and(|room| room.promised > room.there) {
            problems.push(
                "Allocated quotas exceed available disk space. Lower FREEINK_QUOTA_MB".into(),
            );
        }
        Ok(Now {
            version: env!("CARGO_PKG_VERSION"),
            registration: c.config.registration,
            now: crate::now(),
            since: c.since,
            problems,
            backup_to: c.config.backup_to.clone(),
            backup_at: c.db.done_at(backup::COMPLETE)?,
            waiting: c.news.count(),
            room: room.map(|room| [room.promised, room.there]),
            quota: c.config.quota,
            accounts: c.accounts()?,
            invites: c.invites()?,
            requests: c.metrics.all(),
        })
    })
    .await
}

/// Whoever is here may know why something is refused. Others learn only that it is.
fn say<T>(done: Result<T, Fault>) -> Result<Result<T, String>, Fault> {
    match done {
        Err(Fault::Broken(why)) => Ok(Err(why)),
        done => done.map(Ok),
    }
}

async fn invite(State(cloud): App, _: Admin) -> Answer {
    answer(cloud, |c| say(c.new_invite())).await
}

#[derive(Deserialize)]
struct Uninvite {
    name: String,
}

async fn uninvite(State(cloud): App, _: Admin, Message(ask): Message<Uninvite>) -> Answer {
    answer(cloud, move |c| say(c.remove_invite(&ask.name))).await
}

#[derive(Deserialize)]
struct Quota {
    user: String,
    mb: u32,
}

async fn quota(State(cloud): App, _: Admin, Message(ask): Message<Quota>) -> Answer {
    let bytes = u64::from(ask.mb) << 20;
    answer(cloud, move |c| say(c.set_quota(&ask.user, bytes))).await
}

#[derive(Deserialize)]
struct Delete {
    user: String,
}

async fn delete(State(cloud): App, _: Admin, Message(ask): Message<Delete>) -> Answer {
    let done = answer(cloud.clone(), move |c| say(c.remove_user(&ask.user))).await;
    // If this fails or the server stops, the next `upkeep` does it.
    tokio::task::spawn_blocking(move || cloud.clear_deleted_accounts());
    done
}

#[derive(Deserialize)]
struct Unlink {
    link: Uuid,
}

async fn unlink(State(cloud): App, _: Admin, Message(ask): Message<Unlink>) -> Answer {
    answer(cloud, move |c| say(c.remove_link(ask.link))).await
}
