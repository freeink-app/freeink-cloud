# Host FreeInk Cloud yourself

The server is one program with one data folder. It keeps notes encrypted and cannot read them, so **nobody can rescue a user who lost both password and recovery code**, you included.

You need 1 core, 512 MB of memory, and a local disk with room for the notes: 2 GB for each account at most, unless you change it. A network share is not good enough for the database. For other devices than this computer you need a domain, because clients accept plain HTTP only on the same computer.

## Start

With Docker (Compose 2.24 or newer):

```sh
git clone https://github.com/freeink-app/freeink-cloud && cd freeink-cloud
cp .env.example .env                      # set DOMAIN, and a place for backups
docker compose --profile tls up -d        # Caddy gets the certificate by itself
docker compose exec server freeink-cloud invite
```

This downloads the image of the version that `compose.yaml` names, for Intel, AMD and ARM processors. Add `--build` to build it from the folder instead, which takes more than 512 MB of memory.

Without `--profile tls` the server is only at `http://127.0.0.1:8080`, for a try or behind your own proxy.

Without Docker, with a current Rust (tested with 1.100):

```sh
cargo install --locked --git https://github.com/freeink-app/freeink-cloud freeink-cloud
FREEINK_DATA=/var/lib/freeink-cloud freeink-cloud serve
```

Your own proxy must allow bodies of 8 MB and answers that take 30 seconds (devices wait for news of each other that way, and most proxies allow 60), and append the address of the client to `X-Forwarded-For`. Then set `FREEINK_BEHIND_PROXY=1`. Without a proxy it must stay `0`, or anybody can pretend to have another address and guess passwords faster.

## Accounts

Everybody needs an invitation, which is good for one account and 30 days. `FREEINK_REGISTRATION=open` lets everybody in, `closed` nobody.

```sh
freeink-cloud invite                 # print an invitation
freeink-cloud accounts               # who uses how much
freeink-cloud quota <user> <MB>      # more or less space for one account
freeink-cloud delete <user>          # delete an account and its notes
```

With Docker, put `docker compose exec server` in front of each. The server may be running.

An account that is full keeps working on its devices, but new changes stay there. Space becomes free when old versions and deleted notes expire. A client can also delete them for good at once, but FreeInk has no button for that. Word notes need the most, because a new version sends all of the text again. Pictures are sent once, except in files of up to 1 MB, which are sent as a whole. So versions that need much space stay for a shorter time. Everything counts what it takes on the disk: at least 4 KB for each object, and 160 bytes for each row in the database.

## Settings

All settings are environment variables. [.env.example](../.env.example) lists them.

| Variable | Default | |
|---|---|---|
| `FREEINK_DATA` | `data` | The data folder |
| `FREEINK_BIND` | `127.0.0.1:8080` | Where the server listens |
| `FREEINK_REGISTRATION` | `invite` | `invite`, `open` or `closed` |
| `FREEINK_QUOTA_MB` | 2048 | Space of an account, with its history |
| `FREEINK_BEHIND_PROXY` | 0 | 1 if a proxy tells the address of the client |
| `FREEINK_KEEP_ALL_HOURS` | 24 | How long one of every 5 minutes stays. In the first hour, all replaced versions do. Before 0.3.0, all did for this time |
| `FREEINK_KEEP_HOURLY_DAYS` | 7 | How long one of each hour stays |
| `FREEINK_KEEP_DAILY_DAYS` | 90 | How long one of each day stays |
| `FREEINK_KEEP_LARGE_DAYS` | 14 | How long one of each day stays of versions of a Word file that need more than 1 MB for themselves. They have no hourly ones. Pictures that other versions have, too, do not count |
| `FREEINK_KEEP_DELETED_DAYS` | 30 | How long a deleted note can come back |
| `FREEINK_BACKUP_TO` | none | A folder or `s3://bucket/folder` |
| `FREEINK_BACKUP_HOURS` | 24 | How often |
| `FREEINK_BACKUP_KEEP_DAYS` | 35 | How long copies stay |
| `FREEINK_OBJECTS` | in the data folder | `s3://bucket/folder`, or another folder |
| `FREEINK_METRICS_BIND` | off | Address for Prometheus, such as `127.0.0.1:9090` |
| `FREEINK_LOG` | `info` | `error`, `warn`, `info` or `debug` |

Places in S3 need `AWS_ENDPOINT_URL`, `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, and `AWS_REGION` for some companies. With `BACKUP_` in front they are for the backup only.

## Backups

Synchronization is no backup: what one device deletes goes everywhere. Set `FREEINK_BACKUP_TO`, or run a command at your own times:

```sh
freeink-cloud backup /mnt/other-disk/freeink
freeink-cloud backup s3://bucket/freeink
```

- The place must be on another disk, better in another house. The volume `backup` of `compose.yaml` is on the same disk: use a folder of another disk instead, or S3.
- It has a copy of the database for each backup and every object once. The first backup takes long, later ones only what is new.
- Every copy of the last two days stays, and one of each day before, for 35 days.
- Everything in it is encrypted but the user names, device names, sizes and times. It has no sessions, so it opens no account.
- Give the backup a key of its own that cannot delete, if your company offers it. The server then says in the log that old backups could not be removed, and all is well. Remove old files with a rule of the bucket, but **never files under `objects/`**: an old one may be needed by the newest backup.
- A backup that fails is tried again after an hour. If objects are missing or damaged on the server, the backup has everything else, and says that it is not complete.

The server looks at every object in its data folder once a week, and fetches one that is missing or damaged from the backup. `freeink-cloud check` does the same at once. `freeink-cloud check <place>` reads a whole backup and tells what it lacks. Still, try to restore one now and then: a backup that was never tried is none.

## Restore

Restoring needs an empty data folder. Never write over the old one before all is well.

```sh
# Without Docker: stop the server first.
FREEINK_DATA=/var/lib/freeink-new freeink-cloud restore /mnt/other-disk/freeink
FREEINK_DATA=/var/lib/freeink-new freeink-cloud serve

# With Docker:
docker compose stop server
docker compose run --rm -e FREEINK_DATA=/data/new server restore /backup
echo FREEINK_DATA=/data/new >> .env
docker compose --profile tls up -d
```

It takes the newest copy. `restore <place> db/<time>.db` takes an older one.

Then all devices have to sign in again. They notice that the server came back from a backup, and send what it lacks. So only notes are lost that no device has any more. If objects are missing in the backup, the command says how many, and restores everything else.

**Never just start a server with an old data folder,** such as a snapshot of the disk. The devices cannot notice that, and may take old pages for new ones. If there is nothing else, stop the server and run `freeink-cloud repair` before it starts again. It is also for objects that are lost and in no backup. The devices then compare everything, as after `restore`, and send what they still have.

## Upgrade

```sh
git pull && docker compose --profile tls up -d
```

**Hear of new versions:** on [GitHub](https://github.com/freeink-app/freeink-cloud), choose *Watch → Custom → Releases*. GitHub then writes you an email for each. A release says if it fixes a hole. Install those soon.

Make a backup before. If the database needs a change, the server also writes `before-migration-<number>.db` into the data folder first. Older FreeInk versions keep working with a newer server for at least 12 months.

To go back: stop the server, move `freeink-cloud.db`, `freeink-cloud.db-wal` and `freeink-cloud.db-shm` away, rename the copy to `freeink-cloud.db`, and start the old version: `git checkout v<number>`, then the same `docker compose` command. The devices send again what came after the copy.

## Watch it

- `/health/live` answers when the program runs, and `/health/ready` when database and disk work and at least 512 MB are free. Below that, uploads are refused, and below 256 MB all changes but deletions, so that the database never runs out of room.
- `/health/backup` answers with 200 if the last complete backup is younger than two days, and with 503 otherwise. Also with 503 if objects are lost that no backup has: run `check` to see them, and `repair`.
- **Set an alarm from outside**, with any service that asks an address every few minutes and writes to you: one for `/health/ready` (the server is down, or its disk is full) and one for `/health/backup`. The addresses are public and tell nothing else.
- `/metrics` has requests and times by route, accounts, bytes, free space, and `freeink_last_backup_seconds`, for Prometheus.
- The log is JSON on the standard error, and Docker keeps the last 50 MB. It has routes, status and times, and no names, addresses or content. Requests that came too often are only in the metrics. If the clock makes a jump of more than a month, the server says so there and removes nothing old for a day. Then set the clock right. A user can tell you the `x-request-id` of a failed request. Caddy has no access log unless you add one.

## What you can see, and must protect

You can see user names, device names, how many notes and pages there are, their sizes, and when they change. You cannot see titles, text, ink or files. Whoever gets your disk sees the same. Law may still count this as personal data.

One server process per data folder: the second one refuses to start. More than one server at once is not possible. [DESIGN.md](DESIGN.md) has measurements: one should be enough for thousands of users.
