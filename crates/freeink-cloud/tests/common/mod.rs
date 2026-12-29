//! A server without a network, and a library in memory that behaves like the one of FreeInk.
#![allow(dead_code)] // each test uses a part of it

pub mod disk;
pub mod library;
pub mod user;

use axum::Router;
use axum::body::Body;
use freeink_cloud::config::Config;
use freeink_cloud::{Cloud, http};
use freeink_sync::api::{Api, Http, Request};
use freeink_sync::wire::Registration;
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tower::ServiceExt;

pub struct Server {
    pub cloud: Arc<Cloud>,
    app: Router,
    runtime: Runtime,
}

/// A new folder, which goes with the test.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        let name = format!("freeink-test-{}", uuid::Uuid::new_v4());
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn config(data: &Path) -> Config {
    let mut config = Config::read(|name| match name {
        "FREEINK_DATA" => Some(data.to_string_lossy().into()),
        "FREEINK_QUOTA_MB" => Some("100".into()), // the disk of a test may be small
        _ => None,
    });
    let config = config.as_mut().unwrap();
    config.registration = Registration::Open;
    config.clone()
}

impl Server {
    pub fn new(folder: &Folder) -> Self {
        Self::with(config(&folder.0))
    }

    pub fn with(config: Config) -> Self {
        let mut cloud = Cloud::open(config).unwrap();
        cloud.limits.off = true;
        Self::of(cloud)
    }

    pub fn of(cloud: Cloud) -> Self {
        let cloud = Arc::new(cloud);
        Self {
            app: http::app(cloud.clone()),
            cloud,
            // So few that a request which holds one for long would hold up the others.
            runtime: tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .max_blocking_threads(4)
                .build()
                .unwrap(),
        }
    }

    pub fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Body>,
    ) -> (u16, Vec<u8>) {
        let bearer = token.map(|token| format!("Bearer {token}"));
        let header = bearer.as_deref().map(|bearer| ("authorization", bearer));
        self.ask(method, path, header.as_slice(), body)
    }

    pub fn ask(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl Into<Body>,
    ) -> (u16, Vec<u8>) {
        let mut request = axum::http::Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(body.into()).unwrap();
        self.runtime.block_on(async {
            let answer = self.app.clone().oneshot(request).await.unwrap();
            let status = answer.status().as_u16();
            let kept = answer.headers().get("cache-control");
            assert_eq!(kept.unwrap(), "no-store", "a browser keeps {method} {path}");
            // An error while reading is what a client sees as a lost connection.
            let body = answer.into_body().collect().await;
            body.map_or((0, Vec::new()), |body| (status, body.to_bytes().to_vec()))
        })
    }

    /// A header of an answer.
    pub fn header(&self, path: &str, name: &str) -> Option<String> {
        let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
        let answer = self.runtime.block_on(self.app.clone().oneshot(request));
        let value = answer.unwrap().headers().get(name).cloned();
        value.map(|value| value.to_str().unwrap().into())
    }

    /// Sends a request whose body never ends.
    pub fn hang(&self, method: &str, path: &str, token: &str) {
        let begin = stream::iter([Ok::<_, std::io::Error>("begin")]);
        let request = axum::http::Request::builder().method(method).uri(path);
        let request = request.header("authorization", format!("Bearer {token}"));
        let body = Body::from_stream(begin.chain(stream::pending()));
        let answer = self.app.clone().oneshot(request.body(body).unwrap());
        self.runtime.spawn(answer);
    }

    pub fn metrics(&self) -> String {
        let request = axum::http::Request::get("/metrics").body(Body::empty());
        let answer = http::metrics(self.cloud.clone()).oneshot(request.unwrap());
        let body = self
            .runtime
            .block_on(async { answer.await.unwrap().into_body().collect().await });
        String::from_utf8(body.unwrap().to_bytes().to_vec()).unwrap()
    }

    /// For programs outside of the test, with `more` pages beside the server's own.
    pub fn listen(&self, more: Router) -> SocketAddr {
        let listener = self.runtime.block_on(TcpListener::bind("127.0.0.1:0"));
        let listener = listener.unwrap();
        let address = listener.local_addr().unwrap();
        let app = self.app.clone().merge(more);
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        self.runtime
            .spawn(async move { axum::serve(listener, app).await });
        address
    }

    pub fn api(&self) -> Api<&Self> {
        Api::new(self, None)
    }
}

impl Http for &Server {
    fn send(&mut self, r: Request) -> Result<(u16, Vec<u8>), String> {
        Ok(Server::send(self, r.method, &r.path, r.token, r.body))
    }
}

/// Small random numbers, the same ones for the same seed.
#[derive(Debug, Clone)]
pub struct Random(pub u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> Option<&'a T> {
        list.get(self.below(list.len()))
    }

    pub fn id(&mut self) -> uuid::Uuid {
        uuid::Uuid::from_u64_pair(self.next(), self.next())
    }
}
