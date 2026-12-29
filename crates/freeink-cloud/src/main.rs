use freeink_cloud::config::Config;
use freeink_cloud::{Cloud, DAY, Fault, backup, http, now, repair};
use std::fs::{File, TryLockError};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const HELP: &str =
    "FreeInk Cloud server. Settings are read from environment variables (see .env.example).

  freeink-cloud serve                   Start the server
  freeink-cloud invite                  Create a new invite code (valid for 30 days)
  freeink-cloud invites                 List open invitations
  freeink-cloud uninvite <invitation>   Revoke an invitation
  freeink-cloud accounts                List accounts and disk usage
  freeink-cloud quota <user> <MB>       Set storage quota for an account
  freeink-cloud delete <user>           Delete an account and its server-side notes
  freeink-cloud unlink <link>           End a share link (the letters between # and the dot)
  freeink-cloud admin                   Enable /admin and print a new password
  freeink-cloud admin off               Disable /admin
  freeink-cloud backup [place]          Back up to a folder or s3://bucket/folder
  freeink-cloud restore <place> [copy]  Restore a backup into an empty data folder
  freeink-cloud check                   Verify stored objects (repairs from backup if set)
  freeink-cloud check <place>           Verify that a backup is complete
  freeink-cloud repair                  After unrecoverable loss or restoring an old disk
                                        snapshot: prompt devices to re-upload missing data
  freeink-cloud health                  Check whether the running server is ready";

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
        ["invites"] => {
            for (name, days) in Cloud::open_beside(config)?.invites()? {
                println!("{name}\tgood for {days} more days");
            }
            Ok(())
        }
        ["uninvite", invite] => {
            let found = Cloud::open_beside(config)?.remove_invite(invite)?;
            found_it(found, "invitation")
        }
        ["accounts"] => list_accounts(&Cloud::open_beside(config)?),
        ["quota", user, mb] => {
            let mb = mb.parse::<u32>().ok();
            let mb = mb.ok_or(Fault::Broken("the space is a number of MB".into()))?;
            let bytes = u64::from(mb) * 1024 * 1024;
            let found = Cloud::open_beside(config)?.set_quota(user, bytes)?;
            found_it(found, "user")
        }
        ["delete", user] => {
            let cloud = Cloud::open_beside(config)?;
            found_it(cloud.remove_user(user)?, "user")?;
            cloud.clear_deleted_accounts()
        }
        ["unlink", link] => {
            let link = link.parse();
            let link = link.map_err(|_| Fault::Broken("this is not the id of a link".into()))?;
            found_it(Cloud::open_beside(config)?.remove_link(link)?, "link")
        }
        ["admin"] => {
            println!("{}", Cloud::open_beside(config)?.new_admin_password()?);
            Ok(())
        }
        ["admin", "off"] => {
            let was_on = Cloud::open_beside(config)?.remove_admin_page()?;
            println!("{}", if was_on { "It is off." } else { "It was off." });
            Ok(())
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
        ["check"] => all_there(repair::check(&config, None)?.len() as u64),
        ["check", place] => all_there(repair::check_backup(&config, place)?),
        ["repair"] => {
            let _lock = lock(&config)?;
            let lost = repair::repair(&config)?;
            println!("Done. {lost} objects are lost. The devices send what they still have.");
            Ok(())
        }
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

fn all_there(bad: u64) -> Result<(), Fault> {
    if bad > 0 {
        let why = format!("{bad} objects are missing or damaged");
        return Err(Fault::Broken(why));
    }
    println!("Everything is there.");
    Ok(())
}

fn found_it(found: bool, what: &str) -> Result<(), Fault> {
    if !found {
        return Err(Fault::Broken(format!("there is no such {what}")));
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
    let done = backup::backup(config, place)?;
    println!("Wrote {} and {} new objects.", done.name, done.new);
    match done.bad {
        0 => Ok(()),
        bad => Err(Fault::Broken(format!(
            "{bad} objects are missing or damaged on the server, so the backup is not complete. \
             `freeink-cloud check` names them"
        ))),
    }
}

fn list_accounts(cloud: &Cloud) -> Result<(), Fault> {
    for row in cloud.accounts()? {
        let days = row.used.map(|used| (now() - used) / DAY);
        let used = days.map_or("no device".into(), |d| format!("used {d} days ago"));
        let (user, mb, quota) = (row.user, row.bytes >> 20, row.quota >> 20);
        println!("{user}\t{mb} of {quota} MB\t{used}\t{} links", row.links);
    }
    if let Some(room) = cloud.db.read(|tx| cloud.room(tx))? {
        let [promised, there] = [room.promised, room.there].map(|bytes| bytes >> 20);
        println!("Together, with open invitations: up to {promised} of {there} MB on the disk");
        if promised > there {
            eprintln!("Warning: the accounts could fill the disk. Lower FREEINK_QUOTA_MB");
        }
    }
    if let Some(why) = backup::is_late(&cloud.config, &cloud.db)? {
        eprintln!("Warning: {why}");
    }
    Ok(())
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
    if cloud.config.backup_to.is_none()
        && let Some(why) = backup::is_late(&cloud.config, &cloud.db)?
    {
        tracing::warn!(why, "FREEINK_BACKUP_TO is not set");
    }
    if let Some(room) = cloud.db.read(|tx| cloud.room(tx))?
        && room.promised > room.there
    {
        tracing::warn!(
            room.promised,
            room.there,
            "the accounts could fill the disk"
        );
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
        let done = tokio::task::spawn_blocking(move || cloud.take_care(now()));
        if let Ok(Err(e)) = done.await {
            tracing::error!(why = %e, "a daily job failed");
        }
    }
}
