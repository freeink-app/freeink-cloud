//! Links to a copy of a note: for their owner, for those who open them, and the page at `/s` for
//! everybody who has no FreeInk yet.

use super::{
    Answer, App, MESSAGE, Message, OfRequest, address, answer_to, json, object_name, remove,
    send_object, work, work_for,
};
use crate::accounts::Caller;
use crate::limits::Who;
use crate::links::NO_LINK;
use crate::objects::name;
use crate::{Cloud, Fault, RESERVE, now};
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::{HeaderValue, header, request::Parts};
use axum::middleware;
use axum::response::Response;
use axum::routing::{get, put};
use freeink_sync::wire::{Problem, PutLink};
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

/// The page has the key in its address. It may not send anything anywhere.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src data:; \
    form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

pub(super) fn routes(cloud: &Cloud) -> Router<Arc<Cloud>> {
    if !cloud.config.links {
        return Router::new();
    }
    // Always the same few bytes, and no work. A class behind one address may ask for them at once.
    let file = |kind: &'static str, text: &'static str| {
        get(async move || ([(header::CONTENT_TYPE, kind)], text))
    };
    let page = Router::new()
        .route(
            "/s",
            file("text/html; charset=utf-8", include_str!("links/page.html")),
        )
        .route(
            "/s/page.js",
            file(
                "text/javascript; charset=utf-8",
                include_str!("links/page.js"),
            ),
        )
        .route(
            "/s/page.css",
            file("text/css; charset=utf-8", include_str!("links/page.css")),
        )
        .layer(middleware::map_response(async |page| {
            super::admin::safe(page, POLICY)
        }));
    Router::new()
        .route("/v1/links", get(links))
        .route("/v1/links/{link}", put(put_link).delete(end_link))
        .route("/v1/shared/{link}", get(shared))
        .route("/v1/shared/{link}/{hash}", get(shared_object))
        .layer(DefaultBodyLimit::max(MESSAGE))
        .merge(page)
}

async fn links(State(cloud): App, caller: Caller) -> Answer {
    answer_to(caller, cloud, |c, caller| c.links(caller)).await
}

async fn put_link(
    State(cloud): App,
    caller: Caller,
    Path(link): Path<Uuid>,
    Message(new): Message<PutLink>,
) -> Answer {
    let account = caller.account;
    let done = work_for(caller, cloud.clone(), move |c, caller| {
        if c.has_less_than(RESERVE / 2) {
            return Err(Fault::Broken("the disk is full".into()));
        }
        c.put_link(caller, link, &new)
    });
    let (until, unused) = done.await?;
    remove(cloud, account, unused);
    Ok(json(&until))
}

async fn end_link(State(cloud): App, caller: Caller, Path(link): Path<Uuid>) -> Answer {
    let account = caller.account;
    let done = work_for(caller, cloud.clone(), move |c, caller| {
        c.end_link(caller, link)
    });
    remove(cloud, account, done.await?);
    Ok(json(&()))
}

/// Somebody who opens a link. Such requests never take the turn of the account.
struct Visitor(IpAddr);

impl FromRequestParts<Arc<Cloud>> for Visitor {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, cloud: &Arc<Cloud>) -> Result<Self, Fault> {
        let address = address(parts, cloud);
        cloud.limits.check(Who::Visitor(address))?;
        let busy = cloud.limits.begin(Who::Visitor(address))?;
        if let Some(of_request) = parts.extensions.get::<OfRequest>() {
            let _ = of_request.set(busy);
        }
        Ok(Self(address))
    }
}

/// Looks for something of a link. Whoever only guesses is limited like every stranger.
async fn find<T: Send + 'static>(
    cloud: &Arc<Cloud>,
    Visitor(address): Visitor,
    link: Uuid,
    what: impl FnOnce(&Cloud) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let found = work(cloud.clone(), what).await;
    let who = match &found {
        Err(Fault::Say(Problem::NotFound, _)) => Who::Address(address),
        _ => Who::Link(link),
    };
    cloud.limits.check(who)?;
    found
}

/// A proxy that keeps an answer would go on when the link has ended.
fn not_to_keep(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn shared(State(cloud): App, visitor: Visitor, Path(link): Path<Uuid>) -> Answer {
    let (account, shared) = find(&cloud, visitor, link, move |c| c.shared(link)).await?;
    let answer = json(&shared);
    let size = axum::body::HttpBody::size_hint(answer.body()).lower();
    cloud.limits.send(account, size, now())?;
    Ok(not_to_keep(answer))
}

async fn shared_object(
    State(cloud): App,
    visitor: Visitor,
    Path((link, hash)): Path<(Uuid, String)>,
) -> Answer {
    let hash = object_name(&hash)?;
    let object = find(&cloud, visitor, link, move |c| {
        let account = c.shared_object(link, hash)?;
        c.limits.send(account, 0, now())?;
        let object = c.objects.get(&name(account, &hash))?.ok_or(NO_LINK)?;
        Ok((account, object))
    });
    let (account, object) = object.await?;
    let count = move |c: &Cloud, size: usize| c.limits.send(account, size as u64, now());
    Ok(not_to_keep(send_object(cloud, object, count)))
}
