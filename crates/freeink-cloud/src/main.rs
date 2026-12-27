use freeink_cloud::accounts::remove_account;
use freeink_cloud::config::Config;
use freeink_cloud::{Cloud, Fault, backup, http, now};
use rusqlite::{OptionalExtension, params};
use std::fs::{File, TryLockError};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const HELP: &str = "The FreeInk Cloud server. Settings come from the environment, see .env.example.

  freeink-cloud serve                   Run the server
  freeink-cloud invite                  Print an invitation for a new account
  freeink-cloud accounts                List the accounts and their space
  freeink-cloud quota <user> <MB>       Give an account more or less space
  freeink-cloud delete <user>           Delete an account and its notes
  freeink-cloud backup [place]          Back up to a folder or s3://bucket/folder
  freeink-cloud restore <place> [copy]  Bring back a backup into an empty data folder
  freeink-cloud check                   Look for missing and damaged objects
  freeink-cloud health                  Ask the running server whether it is well";

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_env("FREEINK_LOG").unwrap_or_else(|_| "info".into());
    let log = tracing_subscriber::fmt().json().with_env_filter(filter);
    log.with_writer(std::io::stderr).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = Config::from_env()
        .map_err(Fault::Broken)
        .and_then(|config| run(config, &args));
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: Config, args: &[&str]) -> Result<(), Fault> {
    match args {
        ["serve"] => {
            let _lock = lock(&config)?;
            serve(config)
        }
        ["invite"] => {
            println!("{}", Cloud::open_beside(config)?.new_invite()?);
            Ok(())
        }
        ["accounts"] => list_accounts(&Cloud::open_beside(config)?),
        ["quota", user, mb] => {
            let bytes = mb
                .parse::<i64>()
                .ok()
                .and_then(|mb| mb.checked_mul(1024 * 1024));
            let bytes = bytes.ok_or(Fault::Broken("the space is a number of MB".into()))?;
            let sql = "UPDATE accounts SET quota = ?2 WHERE user = ?1";
            let cloud = Cloud::open_beside(config)?;
            let found = cloud
                .db
                .write(|tx| Ok(tx.execute(sql, params![user, bytes])?))?;
            found_user(found > 0)
        }
        ["delete", user] => {
            let cloud = Cloud::open_beside(config)?;
            let found = cloud.db.write(|tx| {
                let sql = "SELECT id FROM accounts WHERE user = ?1";
                let id = tx.query_row(sql, [user], |r| r.get(0)).optional()?;
                id.map(|id| remove_account(tx, id)).transpose()
            })?;
            found_user(found.is_some())?;
            cloud.clear_deleted_accounts()
        }
        ["backup"] => match config.backup_to.clone() {
            Some(place) => back_up(&config, &place),
            None => Err(Fault::Broken("say where, or set FREEINK_BACKUP_TO".into())),
        },
        ["backup", place] => back_up(&config, place),
        ["restore", place, copy @ ..] if copy.len() < 2 => {
            let _lock = lock(&config)?;
            let missing = backup::restore(&config, place, copy.first().copied())?;
            println!("Restored. {missing} objects were missing in the backup.");
            Ok(())
        }
        ["check"] => match backup::check(&config)? {
            0 => {
                println!("Everything is there.");
                Ok(())
            }
            bad => Err(Fault::Broken(format!(
                "{bad} objects are missing or damaged"
            ))),
        },
        ["health"] => {
            let url = format!("http://127.0.0.1:{}/health/ready", config.bind.port());
            let answer = ureq::get(&url).call();
            answer.map(drop).map_err(|e| Fault::Broken(e.to_string()))
        }
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}

fn found_user(found: bool) -> Result<(), Fault> {
    if !found {
        return Err(Fault::Broken("there is no such user".into()));
    }
    println!("Done.");
    Ok(())
}

/// Two servers must not use one folder.
fn lock(config: &Config) -> Result<File, Fault> {
    std::fs::create_dir_all(&config.data)?;
    let file = File::create(config.data.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            Err(Fault::Broken("another server uses this data folder".into()))
        }
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn back_up(config: &Config, place: &str) -> Result<(), Fault> {
    let (name, new) = backup::backup(config, place)?;
    println!("Wrote {name} and {new} new objects.");
    Ok(())
}

fn list_accounts(cloud: &Cloud) -> Result<(), Fault> {
    cloud.db.read(|tx| {
        let mut stmt = tx.prepare(
            "SELECT user, bytes / 1048576, coalesce(quota, ?1) / 1048576,
                (SELECT max(used) FROM sessions WHERE account = accounts.id)
             FROM accounts ORDER BY user",
        )?;
        let mut rows = stmt.query([cloud.config.quota])?;
        while let Some(r) = rows.next()? {
            let days = r
                .get::<_, Option<i64>>(3)?
                .map(|used| (now() - used) / (24 * 60 * 60));
            let used = days.map_or("no device".into(), |d| format!("used {d} days ago"));
            let (user, mb, quota): (String, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
            println!("{user}\t{mb} of {quota} MB\t{used}");
        }
        Ok(())
    })
}

#[tokio::main]
async fn serve(config: Config) -> Result<(), Fault> {
    allow_many_connections();
    let cloud = Arc::new(Cloud::open(config)?);
    if let Some(bind) = cloud.config.metrics_bind {
        let listener = TcpListener::bind(bind).await?;
        let app = http::metrics(cloud.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
    }
    tokio::spawn(take_care(cloud.clone()));
    let listener = TcpListener::bind(cloud.config.bind).await?;
    tracing::info!(address = %listener.local_addr()?, "ready");
    let app = http::app(cloud.clone()).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            stop().await;
            cloud.news.stop();
        })
        .await?;
    Ok(())
}

/// Every device keeps a connection open. Many systems allow only 1024 files unless asked.
fn allow_many_connections() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, getrlimit, setrlimit};
        let mut limit = getrlimit(Resource::Nofile);
        let most = limit.maximum.map_or(65_536, |most| most.min(65_536));
        if limit.current.is_some_and(|now| now < most) {
            limit.current = Some(most);
            let _ = setrlimit(Resource::Nofile, limit); // it works without, for fewer devices
        }
    }
}

async fn stop() {
    let ended = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        if let Ok(mut term) = term {
            tokio::select! { _ = ended => {}, _ = term.recv() => {} }
            return;
        }
    }
    let _ = ended.await;
}

/// The daily jobs and backups.
async fn take_care(cloud: Arc<Cloud>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let cloud = cloud.clone();
        let done = tokio::task::spawn_blocking(move || {
            if cloud.is_due("upkeep", 24 * 60 * 60, now())? {
                cloud.upkeep(now())?;
            } else if cloud.is_due("thin", 10 * 60, now())? {
                cloud.thin_recent(now())?;
            }
            let Some(place) = &cloud.config.backup_to else {
                return Ok(());
            };
            if cloud.is_due("backup", cloud.config.backup_every, now())? {
                let (name, new) = backup::backup(&cloud.config, place)?;
                cloud.is_due("backup complete", 0, now())?;
                tracing::info!(name, new, "backup");
            }
            Ok::<_, Fault>(())
        });
        if let Ok(Err(e)) = done.await {
            tracing::error!(why = %e, "a daily job failed");
        }
    }
}
