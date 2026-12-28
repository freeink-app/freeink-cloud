# Host FreeInk Cloud yourself

The server is one program with one data folder. It keeps notes encrypted and cannot read them, so **nobody can rescue a user who lost both password and recovery code**, you included.

You need 1 core, 512 MB of memory, and a local disk with room for the notes: 2 GB for each account, unless you change it. A network share is not good enough for the database. For other devices than this computer you need a domain, because clients accept plain HTTP only on the same computer.

[A public server](#a-public-server-step-by-step) goes from an empty rented computer to a running server with backups and an alarm.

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

## A public server, step by step

Written for Ubuntu 24.04 on a rented computer with an address of its own. CI runs the commands with Docker for every change. Nobody has tried all of this list on a rented computer yet.

**1. Choose the size.** The disk decides, because all accounts together must fit. The server refuses an invitation when they would not.

| Accounts | `FREEINK_QUOTA_MB` | Disk | Memory | Cores |
|---|---|---|---|---|
| 10 | 2048 | 40 GB | 1 GB | 1 |
| 50 | 1024 | 80 GB | 2 GB | 2 |
| 200 | 512 | 160 GB | 2 GB | 2 |

A full page of ink (300 lines) takes 130 KB, so 1 GB is about 8,000 of them, or fewer with their history. Give more to those who need it with `quota`. Processor and memory hardly matter: with 200 users who all write at the same moment, the server took 46 MB and a fifth of one core of an Apple M5. A core of a rented computer is perhaps a quarter as fast, which is an estimate. The backup needs as much space again, at the other company.

**2. Make the computer safe.** Sign in with an SSH key, then:

```sh
apt update && apt upgrade -y && apt install -y docker.io docker-compose-v2 git ufw unattended-upgrades
sed -i 's/^#\?PasswordAuthentication.*/PasswordAuthentication no/' /etc/ssh/sshd_config
sshd -T | grep passwordauthentication      # must say "no", or look into /etc/ssh/sshd_config.d/
systemctl restart ssh                      # keep this window open, and try to sign in from another
ufw allow 22/tcp && ufw allow 80/tcp && ufw allow 443 && ufw enable
```

Docker opens the ports of its programs beside `ufw`. That is fine here: only Caddy is open to all, and the server itself listens on `127.0.0.1`. Never change that line of `compose.yaml` to `8080:8080`.

**3. Point the domain at it:** an `A` record with the IPv4 address, and `AAAA` if it has IPv6. Wait until `dig +short notes.example.org` shows it. Caddy gets the certificate when it starts and renews it by itself. It needs port 80 or 443 from outside.

**4. A place for backups at another company,** so that no single bill, password or fire takes both. Any storage that speaks S3 will do. Make a private bucket, and a key for this bucket only. Turn on versions or a lock against deletion there, if there is one.

**5. Settings.** Take the newest [release](https://github.com/freeink-app/freeink-cloud/releases):

```sh
git clone https://github.com/freeink-app/freeink-cloud /opt/freeink-cloud && cd /opt/freeink-cloud
git checkout v<number>
cp .env.example .env && chmod 600 .env && nano .env
```

Set `DOMAIN`, `FREEINK_QUOTA_MB`, `FREEINK_BACKUP_TO=s3://<bucket>/freeink`, `FREEINK_BACKUP_HOURS=1`, and `AWS_ENDPOINT_URL`, `AWS_REGION`, `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` of the bucket. Leave `FREEINK_REGISTRATION=invite`. Keep a copy of `.env` in your password manager: without it you cannot reach the backup when this computer is gone.

**6. Start, and look at it from another computer:**

```sh
docker compose --profile tls up -d --wait
docker compose exec server freeink-cloud backup    # must say "Wrote …"
curl https://notes.example.org/health/backup       # must say "ok"
docker compose exec server freeink-cloud invite    # for yourself
```

**7. Try to restore, now and every few months.** This brings the newest backup into a volume of its own, beside the running server, reads every object in it, and removes it again. It needs as much free space as the backup has.

```sh
docker compose run --rm -v freeink-try:/data server restore s3://<bucket>/freeink
docker compose run --rm -v freeink-try:/data server check
docker volume rm freeink-try
```

The best proof is a note that somebody reads. Before you remove the volume, start the copy, for this computer only:

```sh
docker compose run --rm -v freeink-try:/data -p 127.0.0.1:8081:8080 \
  -e FREEINK_BACKUP_TO= -e FREEINK_REGISTRATION=closed server
```

**Never leave out `FREEINK_BACKUP_TO=`.** The copy has the same identity as the real server, so it could write into the same backup, and nobody would notice. Sign in with an account that you made for this, in a FreeInk without notes of its own.

**8. Set an alarm** at a service outside of this computer, for the two addresses in [Watch it](#watch-it). Stop the server for some minutes to see that the alarm really comes.

**9. Follow the releases,** see [Upgrade](#upgrade).

**If the computer is gone:** do steps 2, 3 and 5 on a new one with the old `.env`, and before step 6 `docker compose run --rm server restore s3://<bucket>/freeink`. If you forget that, nothing is lost: the empty server does not write over the backup. Stop it with `docker compose --profile tls down`, remove its empty volume with `docker volume rm freeink-cloud_data`, and restore. Then everybody signs in again. If the old computer comes back, never start its server again: both would write into one backup.

## Accounts

Everybody needs an invitation, which is good for one account and 30 days. `FREEINK_REGISTRATION=open` lets everybody in, `closed` nobody.

```sh
freeink-cloud invite                 # print an invitation
freeink-cloud invites                # the open ones, by the start of their hash, and their days
freeink-cloud uninvite <invitation>  # take one back, by its code or by its name in the list
freeink-cloud accounts               # who uses how much, and what all may use together
freeink-cloud quota <user> <MB>      # more or less space for one account
freeink-cloud delete <user>          # delete an account and its notes
```

With Docker, put `docker compose exec server` in front of each. The server may be running.

The server does not know whom an invitation is for. If you want to take back one of many, note its code when you make it.

**The accounts together cannot fill the disk.** An invitation or a larger quota is refused if the quotas of all accounts and open invitations would need more than the disk has. A tenth of it, and 512 MB, stay free for copies of the database, logs and other programs. If you lower `FREEINK_QUOTA_MB` for all, those who have more than that keep their notes and cannot add any. With `s3://` for the objects there is no such limit, and the bill grows instead.

An account that is full keeps working on its devices, but new changes stay there. Space becomes free when old versions and deleted notes expire. A client can also delete them for good at once, but FreeInk has no button for that. Word notes need the most, because a new version sends all of the text again. Pictures are sent once, except in files of up to 1 MB, which are sent as a whole. So versions that need much space stay for a shorter time. Everything counts what it takes on the disk: at least 4 KB for each object, and 160 bytes for each row in the database.

### The admin page

It shows the same in a browser: whether the server is well, the last backup, the accounts and their space, the invitations and the requests. There you can invite somebody, change the space of an account and delete one. It shows no notes, because the server cannot read them.

It is off until you give it an address of its own. With Docker, put this into a file `compose.override.yaml` beside `compose.yaml`:

```yaml
services:
  server:
    environment:
      FREEINK_ADMIN_BIND: 0.0.0.0:8081 # inside of the container
    ports:
      - 127.0.0.1:8081:8081
```

Then:

```sh
docker compose up -d
docker compose exec server freeink-cloud admin   # prints the password, only this once
```

The page is now at `http://127.0.0.1:8081` of the server, and nobody else reaches it. From your own computer, open a tunnel with `ssh -L 8081:127.0.0.1:8081 <server>` and go to `http://127.0.0.1:8081` there. **Never make this address public**, also not through a proxy or a tunnel with a public name: whoever has the password can delete every account.

If you lose the password, or somebody else has seen it, run `freeink-cloud admin` again. The one before stops working at once. The password is not in backups, so a restored server needs a new one.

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
| `FREEINK_BACKUP_KEEP_DAYS` | 35 | How long copies and their objects stay, at least two days |
| `FREEINK_OBJECTS` | in the data folder | `s3://bucket/folder`, or another folder |
| `FREEINK_METRICS_BIND` | off | Address for Prometheus, such as `127.0.0.1:9090` |
| `FREEINK_ADMIN_BIND` | off | Address of the [admin page](#the-admin-page), such as `127.0.0.1:8081` |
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
- It has one version of every 5 minutes of a page, and not each of the last hour.
- **One place for one server.** A server refuses to write into the backup of another one, such as the one that it replaces. Restore that one first. If the server cannot verify the owner of an unexpected copy, it stops the backup. Check the disk or bucket and the newest database copy before trying again.
- A backup that fails is tried again after an hour. If objects are missing or damaged on the server, the backup has everything else, and says that it is not complete.

**A backup at home** needs no company: a small computer with a program that offers a folder as S3, such as [versitygw](https://github.com/versity/versitygw).

- Let only a private network reach it, such as Tailscale or WireGuard. If the server is gone, its new computer has to join that network before it can restore.
- **The first key of such a program can delete everything**, and whoever breaks into the server has the key. So keep copies where that key does not reach: snapshots of the virtual computer, or a daily copy into a folder that the program does not see. Look now and then whether they are made.
- Start versitygw with `--keep-alive`. Without it, every object needs a new connection, which takes twice as long over a network.
- versitygw keeps plain files. So the computer at home can restore without the server and without a key: mount the folder that has `db` and `objects` with `-v <folder>:/backup:ro`, and `restore /backup`.
- When that computer is off, the server goes on and says so in its log every hour. `/health/backup` answers with 503 after two days. When it is back, the next backup needs no help.

The server looks at every object in its data folder once a week, and fetches one that is missing or damaged from the backup. `freeink-cloud check` does the same at once. Once a day it looks whether an object is gone from the backup, and copies that again. `freeink-cloud check <place>` reads a whole backup, also its database, and tells what it lacks. Still, try to restore one now and then: a backup that was never tried is none.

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

It takes the newest copy. `restore <place> db/<time>.db` takes an older one. After an interrupted restore, retry with the same destination. The server checks each object already there before reusing it. With S3 this reads the full object.

Then all devices have to sign in again. They notice that the server came back from a backup, and send what it lacks. So only notes are lost that no device has any more. If objects are missing in the backup, the command says how many, and restores everything else.

**Never just start a server with an old data folder,** such as a snapshot of the disk. The devices cannot notice that, and may take old pages for new ones. If there is nothing else, stop the server and run `freeink-cloud repair` before it starts again. It is also for objects that are lost and in no backup. The devices then compare everything, as after `restore`, and send what they still have.

When an object cannot be recovered, `repair` removes the revisions that need it. If a read fails or the configured backup has no database copies, it stops before removing revisions, and names the file. Check that the disk is mounted or the bucket is reachable, then try again. If only that file is bad, move it away first.

## Move

**An account to another server.** The notes are on the devices, so they go from there:

1. Update FreeInk on every device, open it, and wait until it says "All notes are in the cloud". A device that is left out may bring back what was deleted since.
2. On the first device, turn the cloud off, and create an account on the new server. All notes go there, with files and pictures.
3. On every other device, turn it off, and sign in to the new account. The same notes are not doubled.
4. When all is there, delete the account on the old server.

Earlier versions and deleted notes stay behind. The simulator does this with three devices, and compares every note.

**The whole server to another computer.** Stop it, copy the data folder (the volume `data`) and `.env`, start it there, and change the address of the domain. Nobody has to sign in again. **Never start the old one after that.** Or restore a backup there; then everybody signs in again.

## Upgrade

```sh
docker compose exec server freeink-cloud backup
git fetch --tags && git checkout v<number>
docker compose --profile tls up -d --wait
```

**Hear of new versions:** on [GitHub](https://github.com/freeink-app/freeink-cloud), choose *Watch → Custom → Releases*. GitHub then writes you an email for each. A release says if it fixes a hole. Install those soon.

If the database needs a change, the server also writes `before-migration-<number>.db` into the data folder first. Older FreeInk versions keep working with a newer server for at least 12 months.

To go back: stop the server, move `freeink-cloud.db`, `freeink-cloud.db-wal` and `freeink-cloud.db-shm` away, rename the copy to `freeink-cloud.db`, and start the old version: `git checkout v<number>`, then the same `docker compose` command. The devices send again what came after the copy.

## Watch it

- `/health/live` answers when the program runs, and `/health/ready` when database and disk work and at least 512 MB are free. Below that, uploads are refused, and below 256 MB all changes but deletions, so that the database never runs out of room.
- `/health/backup` answers with 200 if the last complete backup is younger than two days, and with 503 otherwise. Also with 503 if objects are lost that no backup has: run `check` to see them, and `repair`.
- **Set an alarm from outside**, with any service that asks an address every few minutes and writes to you: one for `/health/ready` (the server is down, or its disk is full) and one for `/health/backup`. The addresses are public and tell nothing else.
- `/metrics` has requests and times by route, accounts, bytes, free space, and `freeink_last_backup_seconds`, for Prometheus.
- The log is JSON on the standard error, and Docker keeps the last 50 MB. It has routes, status and times, and no names, addresses or content. Requests that came too often are only in the metrics. If the clock makes a jump of more than a month, the server says so there and removes nothing old for a day. Then set the clock right. A user can tell you the `x-request-id` of a failed request. Caddy writes none either: `Caddyfile` turns off what it says about failed requests, because that has addresses.

## What you can see, and must protect

You can see user names, device names, how many notes and pages there are, their sizes, and when they change. You cannot see titles, text, ink or files. Whoever gets your disk sees the same. Law may still count this as personal data.

One server process per data folder: the second one refuses to start. More than one server at once is not possible. [DESIGN.md](DESIGN.md) has measurements: one should be enough for thousands of users.
