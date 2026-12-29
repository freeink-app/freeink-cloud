//! The requests and their limits.

mod admin;
mod links;
mod watch;

pub use watch::{Metrics, metrics};
use watch::{has_backup, ready, write_down};

use crate::accounts::Caller;
use crate::limits::{self, Busy, Who};
use crate::news::WAIT;
use crate::objects::name;
use crate::{Cloud, Fault, RESERVE};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, FromRequestParts, Path, Query, Request, State,
};
use axum::http::{StatusCode, header, request::Parts};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use freeink_sync::wire::*;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::Digest as _;
use std::fs::File;
use std::io::{Read, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

/// For everything but objects. The largest is a push with all objects that it may have: 1.5 MB.
const MESSAGE: usize = 2 * 1024 * 1024;
/// The same from somebody who is not signed in.
const FIRST_MESSAGE: usize = 16 * 1024;
/// How long a client may say nothing while it sends something, and how long all but an object may
/// take. How long an answer takes does not matter.
const PATIENCE: Duration = Duration::from_secs(30);
const MESSAGE_TIME: Duration = Duration::from_secs(5 * 60);
const PIECE: usize = 64 * 1024;
const JSON: &str = "application/json";
const UNREADABLE: &str = "This request cannot be understood";
const NOTHING: Fault = Fault::Say(Problem::NotFound, "There is nothing here");

type App = State<Arc<Cloud>>;
type Answer = Result<Response, Fault>;

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        use Problem::*;
        let (error, objects) = match &self {
            Self::Say(problem, _) => (*problem, Vec::new()),
            Self::Missing(objects) => (MissingObjects, objects.clone()),
            Self::Broken(_) => (Internal, Vec::new()),
        };
        let message = match &self {
            Self::Broken(why) => {
                tracing::error!(why, "a request failed");
                "Something is wrong with the server. Try again later".into()
            }
            other => other.to_string(),
        };
        let status = match error {
            Conflict | Ahead | Taken => StatusCode::CONFLICT,
            MissingObjects => StatusCode::UNPROCESSABLE_ENTITY,
            QuotaExceeded => StatusCode::INSUFFICIENT_STORAGE,
            SignIn => StatusCode::UNAUTHORIZED,
            WrongProof => StatusCode::FORBIDDEN,
            NotFound => StatusCode::NOT_FOUND,
            Invalid => StatusCode::BAD_REQUEST,
            TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            UpdateRequired => StatusCode::UPGRADE_REQUIRED,
            Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let failure = Failure {
            error,
            message,
            objects,
        };
        // Cloudflare keeps a 404 for `/admin/page.js` otherwise, also after the page was turned on.
        let keep = [(header::CACHE_CONTROL, "no-store")];
        (status, keep, json(&failure)).into_response()
    }
}

fn json(value: &impl Serialize) -> Response {
    let text = serde_json::to_vec(value).expect("messages are JSON");
    ([(header::CONTENT_TYPE, JSON)], text).into_response()
}

/// The body of a request, which is JSON.
struct Message<T>(T);

impl<T: DeserializeOwned> FromRequest<Arc<Cloud>> for Message<T> {
    type Rejection = Fault;

    async fn from_request(request: Request, cloud: &Arc<Cloud>) -> Result<Self, Fault> {
        let body = tokio::time::timeout(MESSAGE_TIME, Bytes::from_request(request, cloud)).await;
        let body = match body {
            Ok(Ok(body)) => body,
            Ok(Err(e)) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                return Err(Fault::Say(Problem::TooLarge, "This request is too large"));
            }
            _ => {
                let message = "This request did not arrive completely";
                return Err(Fault::Say(Problem::Internal, message));
            }
        };
        let read = serde_json::from_slice(&body);
        Ok(Self(
            read.map_err(|_| Fault::Say(Problem::Invalid, UNREADABLE))?,
        ))
    }
}

/// The database and the disk would hold up other requests.
async fn work<T: Send + 'static>(
    cloud: Arc<Cloud>,
    work: impl FnOnce(&Cloud) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let done = tokio::task::spawn_blocking(move || work(&cloud)).await;
    done.unwrap_or_else(|e| Err(Fault::Broken(e.to_string())))
}

async fn answer<T: Serialize + Send + 'static>(
    cloud: Arc<Cloud>,
    what: impl FnOnce(&Cloud) -> Result<T, Fault> + Send + 'static,
) -> Answer {
    Ok(json(&work(cloud, what).await?))
}

/// The same for somebody who is signed in.
async fn work_for<T: Send + 'static>(
    caller: Caller,
    cloud: Arc<Cloud>,
    what: impl FnOnce(&Cloud, &Caller) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let turn = caller.turn.clone().lock_owned().await;
    work(cloud, move |c| {
        let _turn = turn;
        what(c, &caller)
    })
    .await
}

async fn answer_to<T: Serialize + Send + 'static>(
    caller: Caller,
    cloud: Arc<Cloud>,
    what: impl FnOnce(&Cloud, &Caller) -> Result<T, Fault> + Send + 'static,
) -> Answer {
    Ok(json(&work_for(caller, cloud, what).await?))
}

fn token(parts: &Parts) -> Option<String> {
    let token = parts.headers.get(header::AUTHORIZATION)?;
    Some(token.to_str().ok()?.strip_prefix("Bearer ")?.into())
}

impl FromRequestParts<Arc<Cloud>> for Caller {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, cloud: &Arc<Cloud>) -> Result<Self, Fault> {
        let token = token(parts).ok_or(Fault::Say(Problem::SignIn, "Sign in first"))?;
        let caller = work(cloud.clone(), move |c| c.caller(&token)).await;
        if caller.is_err() {
            cloud.limits.check(Who::Address(address(parts, cloud)))?; // somebody may be guessing
        }
        let mut caller = caller?;
        cloud.limits.check(Who::Account(caller.account))?;
        let busy = cloud.limits.begin(Who::Account(caller.account))?;
        caller.turn = busy.turn.clone();
        if let Some(of_request) = parts.extensions.get::<OfRequest>() {
            let _ = of_request.set(busy);
        }
        Ok(caller)
    }
}

/// Counts a request of an account, or of somebody who opens a link, until its answer was sent.
type OfRequest = Arc<OnceLock<Busy>>;

/// Somebody who is not signed in, and may ask only now and then.
struct Stranger(IpAddr);

impl FromRequestParts<Arc<Cloud>> for Stranger {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, cloud: &Arc<Cloud>) -> Result<Self, Fault> {
        let address = address(parts, cloud);
        cloud.limits.check(Who::Address(address))?;
        Ok(Self(address))
    }
}

fn address(parts: &Parts, cloud: &Cloud) -> IpAddr {
    // The proxy adds the last one. Those before it can be made up.
    let told = parts.headers.get_all("x-forwarded-for").iter().next_back();
    let told = told.and_then(|t| t.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
    let told: Option<IpAddr> = told.filter(|_| cloud.config.behind_proxy);
    let direct = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    limits::network(told.or(direct).unwrap_or(IpAddr::from([0; 4])))
}

pub fn app(cloud: Arc<Cloud>) -> Router {
    let first = Router::new()
        .route("/v1/accounts", post(register))
        .route("/v1/kdf", post(kdf))
        .route("/v1/sessions", post(sign_in))
        .layer(DefaultBodyLimit::max(FIRST_MESSAGE));
    let messages = Router::new()
        .route("/v1/server", get(server))
        .route("/v1/sessions/{id}", delete(end_session))
        .route("/v1/account", get(account).delete(delete_account))
        .route("/v1/account/locks", put(set_locks))
        .route("/v1/changes", get(changes))
        .route("/v1/push", post(push))
        .route("/v1/notes/forget", post(forget))
        .route("/v1/notes/{note}", get(note))
        .route("/v1/notes/{note}/{part}", get(history))
        .route("/v1/revisions/unknown", post(unknown_revisions))
        .route("/v1/objects/missing", post(missing_objects))
        .route("/health/live", get(async || "ok"))
        .route("/health/ready", get(ready))
        .route("/health/backup", get(has_backup))
        .layer(DefaultBodyLimit::max(MESSAGE));
    let objects = Router::new().route("/v1/objects/{hash}", put(put_object).get(get_object));
    let nothing = async |_: Stranger| NOTHING;
    first
        .merge(messages)
        .merge(objects)
        .merge(admin::routes(&cloud))
        .merge(links::routes(&cloud))
        .fallback(nothing)
        .method_not_allowed_fallback(nothing)
        .layer(middleware::from_fn_with_state(cloud.clone(), write_down))
        .with_state(cloud)
}

// ---- Accounts ----

async fn server(State(cloud): App) -> Response {
    json(&ServerInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: [PROTOCOL, PROTOCOL],
        registration: cloud.config.registration,
        max_object: MAX_OBJECT,
        max_wait: WAIT,
        links: cloud.config.links.then(crate::links::rules),
    })
}

async fn register(State(cloud): App, _: Stranger, Message(new): Message<Register>) -> Answer {
    answer(cloud, move |c| c.register(&new)).await
}

async fn kdf(State(cloud): App, _: Stranger, Message(ask): Message<AskKdf>) -> Answer {
    answer(cloud, move |c| c.kdf(&ask.user)).await
}

async fn sign_in(
    State(cloud): App,
    Stranger(address): Stranger,
    Message(ask): Message<SignIn>,
) -> Answer {
    let user: String = ask.user.chars().take(64).collect();
    let user = user.to_ascii_lowercase();
    cloud.limits.check(Who::Guess(user.clone(), address))?;
    cloud.limits.check(Who::User(user))?;
    answer(cloud, move |c| c.sign_in(&ask)).await
}

async fn end_session(State(cloud): App, caller: Caller, Path(id): Path<i64>) -> Answer {
    answer_to(caller, cloud, move |c, caller| c.end_session(caller, id)).await
}

async fn account(State(cloud): App, caller: Caller) -> Answer {
    answer_to(caller, cloud, move |c, caller| c.account(caller)).await
}

async fn set_locks(
    State(cloud): App,
    _: Stranger,
    caller: Caller,
    Message(new): Message<NewLocks>,
) -> Answer {
    cloud.limits.check(Who::Proof(caller.account))?;
    answer_to(caller, cloud, move |c, caller| c.set_locks(caller, &new)).await
}

async fn delete_account(
    State(cloud): App,
    _: Stranger,
    caller: Caller,
    Message(ask): Message<DeleteAccount>,
) -> Answer {
    cloud.limits.check(Who::Proof(caller.account))?;
    work_for(caller, cloud.clone(), move |c, caller| {
        c.delete_account(caller, &ask)
    })
    .await?;
    // If this fails or the server stops, the next `upkeep` does it.
    tokio::task::spawn_blocking(move || cloud.clear_deleted_accounts());
    Ok(json(&()))
}

// ---- Notes ----

#[derive(Deserialize)]
struct After {
    #[serde(default)]
    after: u64,
    /// So many seconds the answer may take if nothing is new.
    #[serde(default)]
    wait: u64,
}

async fn changes(State(cloud): App, caller: Caller, Query(ask): Query<After>) -> Answer {
    // From before the first look, so that nothing gets lost between the two.
    let place = (ask.wait > 0).then(|| cloud.news.place(caller.account));
    let place = place.flatten();
    let push = place.as_ref().map(|place| place.push.notified());
    let look = move |c: &Cloud, caller: &Caller| c.changes(caller, ask.after);
    let now = work_for(caller.clone(), cloud.clone(), look).await?;
    if let Some(push) = push.filter(|_| now.seq == ask.after) {
        let wait = Duration::from_secs(ask.wait.min(WAIT));
        if tokio::time::timeout(wait, push).await.is_ok() {
            let look = move |c: &Cloud, caller: &Caller| {
                c.is_signed_in(caller)?; // perhaps not any more
                c.changes(caller, ask.after)
            };
            return answer_to(caller, cloud.clone(), look).await;
        }
    }
    Ok(json(&now))
}

async fn push(State(cloud): App, caller: Caller, Message(push): Message<Push>) -> Answer {
    let account = caller.account;
    let pushed = work_for(caller, cloud.clone(), move |c, caller| {
        let makes_room = push.parts.iter().all(|p| p.body.is_empty());
        if !makes_room && c.has_less_than(RESERVE / 2) {
            return Err(Fault::Broken("the disk is full".into()));
        }
        c.push(caller, &push)
    });
    let (pushed, unused) = pushed.await?;
    remove(cloud, account, unused);
    Ok(json(&pushed))
}

/// Takes objects from the disk that nothing needs any more. Nobody waits for that. If it fails or
/// the server stops, `upkeep` finds them.
fn remove(cloud: Arc<Cloud>, account: i64, unused: Vec<Hash>) {
    if !unused.is_empty() {
        tokio::task::spawn_blocking(move || cloud.remove_objects(account, &unused));
    }
}

async fn note(State(cloud): App, caller: Caller, Path(note): Path<Uuid>) -> Answer {
    answer_to(caller, cloud, move |c, caller| c.note(caller, note)).await
}

async fn history(
    State(cloud): App,
    caller: Caller,
    Path((note, part)): Path<(Uuid, Uuid)>,
) -> Answer {
    answer_to(caller, cloud, move |c, caller| {
        c.history(caller, note, part)
    })
    .await
}

async fn forget(
    State(cloud): App,
    _: Stranger,
    caller: Caller,
    Message(ask): Message<Forget>,
) -> Answer {
    cloud.limits.check(Who::Proof(caller.account))?;
    let account = caller.account;
    let unused = work_for(caller, cloud.clone(), move |c, caller| {
        c.forget(caller, &ask)
    })
    .await?;
    remove(cloud, account, unused);
    Ok(json(&()))
}

fn at_most<T>(list: Vec<T>) -> Result<Vec<T>, Fault> {
    if list.len() > MAX_OBJECTS {
        return Err(Fault::Say(Problem::TooLarge, "Ask for fewer at once"));
    }
    Ok(list)
}

async fn unknown_revisions(
    State(cloud): App,
    caller: Caller,
    Message(revs): Message<Vec<Uuid>>,
) -> Answer {
    let revs = at_most(revs)?;
    answer_to(caller, cloud, move |c, caller| {
        c.unknown_revisions(caller, &revs)
    })
    .await
}

async fn missing_objects(
    State(cloud): App,
    caller: Caller,
    Message(hashes): Message<Vec<Hash>>,
) -> Answer {
    let hashes = at_most(hashes)?;
    answer_to(caller, cloud, move |c, caller| {
        c.missing_objects(caller, &hashes)
    })
    .await
}

// ---- Objects ----

fn object_name(text: &str) -> Result<Hash, Fault> {
    text.parse()
        .map_err(|_| Fault::Say(Problem::Invalid, "An object is named by its SHA-256"))
}

/// An object that is coming in. It goes to the disk piece by piece, so that many at once take
/// little memory. No thread waits for a slow client: there are only some hundred for everybody.
struct Upload {
    path: PathBuf,
    file: File,
    content: sha2::Sha256,
    size: usize,
}

impl Upload {
    fn add(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        self.size += bytes.len();
        if self.size > MAX_OBJECT {
            return Err(TOO_LARGE);
        }
        self.content.update(bytes);
        Ok(self.file.write_all(bytes)?)
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path); // it was moved if all went well
    }
}

const TOO_LARGE: Fault = Fault::Say(Problem::TooLarge, "An object has at most 8 MB");
const INCOMPLETE: Fault = Fault::Say(Problem::Invalid, "The object is incomplete or damaged");

async fn put_object(
    State(cloud): App,
    caller: Caller,
    Path(hash): Path<String>,
    request: Request,
) -> Answer {
    let hash = object_name(&hash)?;
    let size = request.headers().get(header::CONTENT_LENGTH);
    let size = size
        .and_then(|s| s.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(0);
    if size > MAX_OBJECT as u64 {
        return Err(TOO_LARGE);
    }
    let begin = work_for(caller.clone(), cloud.clone(), move |c, caller| {
        c.check_quota(caller, hash, size)?;
        if c.has_less_than(RESERVE) {
            return Err(Fault::Broken("the disk is full".into()));
        }
        let path = c.config.new_file()?;
        Ok(Upload {
            file: File::create(&path)?,
            path,
            content: sha2::Sha256::new(),
            size: 0,
        })
    });
    let mut upload = begin.await?;
    let mut body = request.into_body().into_data_stream();
    // An error, a pause or a client that went away leaves an incomplete object, which is refused.
    while let Some(bytes) = body.next().await {
        let bytes = bytes.map_err(|_| INCOMPLETE)?;
        let add = move |_: &Cloud| upload.add(&bytes).map(|()| upload);
        upload = work(cloud.clone(), add).await?;
    }
    let add = move |c: &Cloud, caller: &Caller| {
        let size = upload.size as u64;
        if hash != Hash(upload.content.clone().finalize().into()) || size == 0 {
            return Err(INCOMPLETE);
        }
        c.check_quota(caller, hash, size)?; // the client may not have told the size
        upload.file.sync_all()?;
        c.add_object(caller, hash, size, &upload.path)
    };
    work_for(caller, cloud, add).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_object(State(cloud): App, caller: Caller, Path(hash): Path<String>) -> Answer {
    let hash = object_name(&hash)?;
    let object = work_for(caller, cloud.clone(), move |c, caller| {
        let missing = Fault::Say(Problem::NotFound, "There is no such object");
        if !c.has_object(caller, hash)? {
            return Err(missing);
        }
        c.objects.get(&name(caller.account, &hash))?.ok_or(missing)
    });
    Ok(send_object(cloud, object.await?, |_, _| Ok(())))
}

/// Sends an object piece by piece. `count` hears of each, and may end it.
fn send_object(
    cloud: Arc<Cloud>,
    object: Box<dyn Read + Send>,
    count: impl Fn(&Cloud, usize) -> Result<(), Fault> + Copy + Send + 'static,
) -> Response {
    let pieces = stream::try_unfold(object, move |mut object| {
        let piece = work(cloud.clone(), move |c| {
            let mut piece = Vec::with_capacity(PIECE);
            (&mut object).take(PIECE as u64).read_to_end(&mut piece)?;
            count(c, piece.len())?;
            Ok((!piece.is_empty()).then(|| (Bytes::from(piece), object)))
        });
        // After an error the client sees that the object is not complete.
        async {
            piece
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))
        }
    });
    let kind = [(header::CONTENT_TYPE, "application/octet-stream")];
    (kind, Body::from_stream(pieces)).into_response()
}
