//! For the administrator: whether the server is well, and what is written down about requests.

use super::{Answer, App, JSON, OfRequest, PATIENCE, Stranger, UNREADABLE, work};
use crate::objects::free_space;
use crate::{Cloud, Fault, RESERVE, backup};
use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use freeink_sync::wire::Problem;
use futures_util::{StreamExt, stream};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use uuid::Uuid;

pub(super) async fn ready(State(cloud): App, _: Stranger) -> Answer {
    work(cloud, |c| {
        c.db.read(|tx| Ok(tx.query_row("SELECT 1", [], |_| Ok(()))?))?;
        let file = c.config.new_file()?;
        std::fs::write(&file, "ready")?;
        std::fs::remove_file(file)?;
        if c.has_less_than(RESERVE) {
            return Err(Fault::Broken("the disk is full".into()));
        }
        Ok("ready".into_response())
    })
    .await
}

/// For an alarm from outside.
pub(super) async fn has_backup(State(cloud): App, _: Stranger) -> Answer {
    work(cloud, |c| match backup::is_late(&c.config, &c.db)? {
        Some(why) => Ok((StatusCode::SERVICE_UNAVAILABLE, why).into_response()),
        None => Ok("ok".into_response()),
    })
    .await
}

/// Counts and times by route and status. No names, addresses or content.
#[derive(Default)]
pub struct Metrics(Mutex<BTreeMap<(String, u16), (u64, f64)>>);

impl Metrics {
    /// Route, status, how many, and seconds for all of them.
    pub(super) fn all(&self) -> Vec<(String, u16, u64, f64)> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let all = all.iter();
        all.map(|((route, status), (n, s))| (route.clone(), *status, *n, *s))
            .collect()
    }
}

pub(super) async fn write_down(State(cloud): App, mut request: Request, next: Next) -> Response {
    let begin = Instant::now();
    // The route as it is in the code, without the ids of a note or an object. Everybody can make up
    // methods, and each would need memory.
    let route = request.extensions().get::<MatchedPath>();
    let route = route.map_or("?", |p| p.as_str());
    let method = match request.method().as_str() {
        known @ ("GET" | "PUT" | "POST" | "DELETE") => known,
        _ => "?",
    };
    let mut route = format!("{method} {route}");
    // Their times say nothing about the server.
    let query = request.uri().query().unwrap_or_default();
    if route.ends_with("/v1/changes") && query.contains("wait=") {
        route.push_str("?wait");
    }
    let busy = OfRequest::default();
    request.extensions_mut().insert(busy.clone());
    let id = Uuid::new_v4().simple().to_string()[..12].to_string();
    let span = tracing::info_span!("request", id);
    let mut response = {
        use tracing::Instrument;
        next.run(request.map(patient)).instrument(span).await
    };
    // A number or an id that is none. Clients expect a `Failure`, and would take a text for the
    // answer of a proxy.
    let kind = response.headers().get(header::CONTENT_TYPE);
    if response.status().is_client_error() && kind.is_none_or(|kind| kind != JSON) {
        response = Fault::Say(Problem::Invalid, UNREADABLE).into_response();
    }
    let (status, seconds) = (response.status().as_u16(), begin.elapsed().as_secs_f64());
    // Strangers must not fill the disk with these lines. The metrics count them all.
    if !route.contains("/health/") && route != "GET /v1/server" && status != 429 {
        tracing::info!(id, route, status, ms = (seconds * 1e3) as u64, "request");
    }
    let mut metrics = cloud
        .metrics
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let entry = metrics.entry((route, status)).or_default();
    *entry = (entry.0 + 1, entry.1 + seconds);
    drop(metrics);
    // For every answer: a browser writes notes and sessions to the disk otherwise, and a proxy goes on
    // with a link that has ended, or with a 404 for an admin page that was turned on meanwhile.
    let no_store = HeaderValue::from_static("no-store");
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    if let Ok(id) = HeaderValue::from_str(&id) {
        response.headers_mut().insert("x-request-id", id);
    }
    if busy.get().is_none() {
        return response;
    }
    let size = response.body().size_hint().exact();
    if let Some(size) = size.filter(|size| *size > 0) {
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_LENGTH, size.into());
    }
    response.map(|body| {
        let pieces = body.into_data_stream().inspect(move |_| {
            let _until_the_end = &busy;
        });
        Body::from_stream(pieces)
    })
}

/// A body that ends with an error when nothing comes for some time.
fn patient(body: Body) -> Body {
    Body::from_stream(stream::unfold(body.into_data_stream(), async |mut body| {
        let next = tokio::time::timeout(PATIENCE, body.next()).await;
        let next = next.unwrap_or_else(|late| Some(Err(axum::Error::new(late))));
        Some((next?, body))
    }))
}

/// For Prometheus, on an address of its own.
pub fn metrics(cloud: Arc<Cloud>) -> Router {
    Router::new()
        .route("/metrics", get(show_metrics))
        .with_state(cloud)
}

async fn show_metrics(State(cloud): App) -> Answer {
    work(cloud, |c| {
        let mut text = String::new();
        let mut line = |name: &str, value: String| {
            let _ = writeln!(text, "freeink_{name} {value}");
        };
        let all = c.metrics.all();
        for (route, status, count, _) in &all {
            let labels = format!("{{route=\"{route}\",status=\"{status}\"}}");
            line(&format!("requests_total{labels}"), count.to_string());
        }
        for (route, status, _, seconds) in &all {
            let labels = format!("{{route=\"{route}\",status=\"{status}\"}}");
            line(
                &format!("request_seconds_total{labels}"),
                seconds.to_string(),
            );
        }
        let sql = "SELECT count(*), coalesce(sum(bytes), 0),
                (SELECT page_count * page_size FROM pragma_page_count, pragma_page_size),
                (SELECT coalesce(max(at), 0) FROM done WHERE name = ?1)
             FROM accounts";
        let numbers: [i64; 4] = c.db.read(|tx| {
            Ok(tx.query_row(sql, [backup::COMPLETE], |r| {
                Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?])
            })?)
        })?;
        let names = [
            "accounts",
            "object_bytes",
            "database_bytes",
            "last_backup_seconds",
        ];
        for (name, number) in names.iter().zip(numbers) {
            line(name, number.to_string());
        }
        line("waiting", c.news.count().to_string());
        if let Some(free) = free_space(&c.config.data) {
            line("free_bytes", free.to_string());
        }
        Ok(text.into_response())
    })
    .await
}
