[Tiếng Việt](SELF-HOSTING.vi.md)

# Self-host FreeInk Cloud

FreeInk Cloud is a single binary backed by one data folder. Notes are encrypted before leaving the device and cannot be read by the server, so **nobody can recover an account if both the password and recovery code are lost**, including you.

Minimum requirements: 1 CPU core, 512 MB of memory, and a local disk with enough space for your accounts (2 GB per account by default). Do not put the database on a network share. If devices outside this machine will connect, you need a domain with HTTPS because clients only allow plain HTTP on `localhost` / `127.0.0.1`.

See [Step-by-step public server setup](#step-by-step-public-server-setup) to go from a fresh VPS to a running server with backups and monitoring.

## Start

With Docker (Compose 2.24 or newer):

```sh
git clone https://github.com/freeink-app/freeink-cloud && cd freeink-cloud
cp .env.example .env                      # set DOMAIN and a backup destination
docker compose --profile tls up -d        # Caddy obtains and renews TLS certificates automatically
docker compose exec server freeink-cloud invite
```

This pulls the prebuilt image matching the version pinned in `compose.yaml` (Intel/AMD and ARM). Add `--build` to build locally instead (requires more than 512 MB of memory).

Without `--profile tls`, the server only listens on `http://127.0.0.1:8080`, which is useful for local testing or running behind your own reverse proxy.

Without Docker, using a current Rust toolchain (tested with 1.100):

```sh
cargo install --locked --git https://github.com/freeink-app/freeink-cloud freeink-cloud
FREEINK_DATA=/var/lib/freeink-cloud freeink-cloud serve
```

If you use your own reverse proxy, make sure it allows request bodies up to 8 MB, timeouts of at least 30 seconds (devices hold requests open to wait for updates; most proxies default to 60 seconds), and appends the client IP to `X-Forwarded-For`. Then set `FREEINK_BEHIND_PROXY=1`. Leave it at `0` when not behind a proxy, otherwise clients can spoof their IP address to bypass rate limits.

## Step-by-step public server setup

Written for Ubuntu 24.04 on a VPS with a public IP address. CI runs the Docker commands on every change, though the full VPS checklist has not been tested end-to-end on a fresh host yet.

**1. Pick a server size.** Disk space is the main constraint because the combined quotas of all accounts must fit on disk. The server rejects new invitations if they would exceed available space.

| Accounts | `FREEINK_QUOTA_MB` | Disk | Memory | Cores |
|---|---|---|---|---|
| 10 | 2048 | 40 GB | 1 GB | 1 |
| 50 | 1024 | 80 GB | 2 GB | 2 |
| 200 | 512 | 160 GB | 2 GB | 2 |

A full handwritten page (300 strokes) takes about 130 KB, so 1 GB holds roughly 8,000 pages (fewer when version history is kept). You can adjust individual limits later with `quota`. CPU and memory usage stay very low: in testing with 200 simultaneous writers, the server used 46 MB of RAM and a fifth of one Apple M5 core. Expect a rented VPS core to be roughly a quarter as fast. Plan for the same amount of backup storage at a separate provider.

**2. Harden the server.** Sign in with an SSH key, then run:

```sh
apt update && apt upgrade -y && apt install -y docker.io docker-compose-v2 git ufw unattended-upgrades
sed -i 's/^#\?PasswordAuthentication.*/PasswordAuthentication no/' /etc/ssh/sshd_config
sshd -T | grep passwordauthentication      # must print "no"; otherwise check /etc/ssh/sshd_config.d/
systemctl restart ssh                      # keep this session open and test SSH login in a new terminal
ufw allow 22/tcp && ufw allow 80/tcp && ufw allow 443 && ufw enable
```

Docker bypasses `ufw` for published ports, which is fine here: only Caddy is exposed publicly, while the server itself binds to `127.0.0.1`. Never change that line in `compose.yaml` to `8080:8080`.

**3. Point your domain at the server:** create an `A` record for IPv4 (and `AAAA` if the server has IPv6). Wait until `dig +short notes.example.org` returns your server's IP. Caddy requests and renews the TLS certificate automatically as long as port 80 or 443 is reachable from the internet.

**4. Set up offsite backups** with a different provider so a single outage, compromised password, or billing issue cannot take down both your server and backups. Any S3-compatible storage works. Create a private bucket and an access key scoped to that bucket only. Enable versioning or object locking if available.

**5. Configure environment variables.** Clone the latest [release](https://github.com/freeink-app/freeink-cloud/releases):

```sh
git clone https://github.com/freeink-app/freeink-cloud /opt/freeink-cloud && cd /opt/freeink-cloud
git checkout v<number>
cp .env.example .env && chmod 600 .env && nano .env
```

Set `DOMAIN`, `FREEINK_QUOTA_MB`, `FREEINK_BACKUP_TO=s3://<bucket>/freeink`, `FREEINK_BACKUP_HOURS=1`, plus `AWS_ENDPOINT_URL`, `AWS_REGION`, `AWS_ACCESS_KEY_ID`, and `AWS_SECRET_ACCESS_KEY` for the bucket. Leave `FREEINK_REGISTRATION=invite`. Save a copy of `.env` in your password manager—you will need it to access backups if the server is lost.

**6. Start and verify from another computer:**

```sh
docker compose --profile tls up -d --wait
docker compose exec server freeink-cloud backup    # should print "Wrote …"
curl https://notes.example.org/health/backup       # should return "ok"
docker compose exec server freeink-cloud invite    # create an invite for yourself
```

**7. Test restoring now and every few months.** This restores the latest backup into a temporary volume alongside the live server, verifies every object, and deletes the volume. You need at least as much free disk space as the backup size.

```sh
docker compose run --rm -v freeink-try:/data server restore s3://<bucket>/freeink
docker compose run --rm -v freeink-try:/data server check
docker volume rm freeink-try
```

The best proof is actually opening a note from the restored copy. Before removing the volume, start it bound to localhost only:

```sh
docker compose run --rm -v freeink-try:/data -p 127.0.0.1:8081:8080 \
  -e FREEINK_BACKUP_TO= -e FREEINK_REGISTRATION=closed server
```

**Never omit `FREEINK_BACKUP_TO=`.** The restored copy shares the same server identity as production and would silently write into the same backup destination. Sign in with a dedicated test account using a FreeInk instance that has no local notes.

**8. Set up external monitoring** for the two health endpoints listed in [Monitoring](#monitoring). Temporarily stop the server for a few minutes to confirm alerts actually fire.

**9. Watch for new releases** (see [Upgrade](#upgrade)).

**If the server is lost:** repeat steps 2, 3, and 5 on a new machine with your saved `.env`. Before step 6, run `docker compose run --rm server restore s3://<bucket>/freeink`. If you forget and start it empty, nothing is overwritten—the server refuses to overwrite another server's backup. Stop it with `docker compose --profile tls down`, remove the empty volume with `docker volume rm freeink-cloud_data`, and run restore. Users will need to sign in again. If the old machine ever comes back online, never start FreeInk Cloud on it again, or both servers will write to the same backup.

## Accounts

By default, every new account requires an invitation code (single-use, valid for 30 days). Set `FREEINK_REGISTRATION=open` to allow open signup, or `closed` to block all new accounts.

```sh
freeink-cloud invite                 # create a new invitation code
freeink-cloud invites                # list open invitations (hash prefix and remaining days)
freeink-cloud uninvite <invitation>  # revoke an invitation by full code or list prefix
freeink-cloud accounts               # list accounts, disk usage, and total promised quota
freeink-cloud quota <user> <MB>      # change storage quota for one account
freeink-cloud delete <user>          # delete an account and its server-side notes
freeink-cloud unlink <link>          # end a share link
```

When using Docker, prefix each command with `docker compose exec server`. All of these can run while the server is online.

The server does not record who each invitation was created for. If you need to revoke a specific one later, keep a note of its code when generating it.

**Combined quotas cannot fill the disk.** Creating an invitation or raising a quota is rejected if the total quota across all accounts and open invitations would exceed usable disk space (90% of disk minus 512 MB reserved for database copies, logs, and the OS). If you lower `FREEINK_QUOTA_MB` below what an account already uses, the account keeps its existing notes but cannot upload new changes. When storing objects in `s3://`, this disk limit does not apply and storage usage grows with billing instead.

A full account keeps working locally on its devices, with new changes queued until space is freed (when old versions or deleted notes expire). Clients can also permanently delete old versions or deleted notes immediately, though the FreeInk app does not currently expose a button for that. Word notes consume the most space because each version re-uploads the full document text. Pictures are uploaded once, except inside files up to 1 MB which are uploaded whole. Large versions are therefore retained for a shorter period. Disk usage counts actual space on disk: at least 4 KB per object and 160 bytes per database row.

### Share links

Users can share a copy of a note as a link. Anyone with the link can open it without an account for 7, 30, or 90 days. The key is in the part of the link after `#`, which never reaches your server, so you cannot read shared notes either. Links open in [the web version](#the-web-version) if you have it. Otherwise the page at `/s` explains to visitors how to open the link in FreeInk.

- **If you receive a complaint about a link**, end it with `freeink-cloud unlink <link>` or on the admin page. Use the 32 letters and digits between `#` and the dot. **Do not store the part after the dot: it is the key to the note.** Copies that people have already opened stay with them.
- Shared copies count toward the owner's quota. An account can have 50 links of up to 200 MB each, and all of its links together send at most 5 GB per day.
- Set `FREEINK_LINKS=off` to disable links, including existing ones.
- **After `restore` or `repair`, all links are gone**, because the owner may have ended one of them in the meantime. Users have to create new ones.

### The admin page

The built-in web dashboard shows server health, the latest backup, accounts and disk usage, invitations, and request statistics. From there you can generate invitations, adjust quotas, end share links, and delete accounts. It never shows note contents because the server cannot read them.

It stays completely disabled (returning 404 like any unknown path) until you generate a password:

```sh
freeink-cloud admin       # enable /admin and print a new password (shown only once)
freeink-cloud admin off   # disable /admin
```

Once enabled, open `https://<your-domain>/admin`—no restart needed.

**Anyone with the admin password can delete every account.** Store it in a password manager and only access `/admin` over HTTPS. If you lose it or think it leaked, run `freeink-cloud admin` again to immediately invalidate the old one. The password is not included in backups, so a restored server always starts with `/admin` disabled.

For an extra layer of protection, you can gate `/admin` at your reverse proxy (for example with Cloudflare Access) or block external access to that path entirely.

### The web version

[FreeInk in the browser](https://github.com/freeink-app/freeink-web) is optional and on trial. Caddy serves it at `https://<your-domain>/app/` from the folder `web` next to `compose.yaml`. While that folder is empty, `/app/` returns 404.

**Whoever can change these files can put a fake page there, which steals the password or key of those who use it, and so opens their notes.** The notes on the server stay encrypted. The desktop app does not have this weakness. If it happens, see [If somebody broke in](#if-somebody-broke-in). Only use an archive whose SHA-256 you compared with the one its authors published, and only over HTTPS.

A release is one archive with `index.html` and a folder named after its hash. Install or upgrade it without a restart, the folder first, so that nobody gets a page without its files:

```sh
cd /opt/freeink-cloud
sha256sum freeink-web-<id>.tar.gz
tar -xzf freeink-web-<id>.tar.gz -C web --exclude index.html
tar -xzOf freeink-web-<id>.tar.gz index.html > web/.next && mv web/.next web/index.html
```

- **To go back**, repeat the last line with the previous archive. Keep the previous folder in `web`: open tabs still need it. Delete older ones after a few days.
- **To turn it off**, delete `web/index.html`. Share links then show the page at `/s` again. Tabs that are open keep working until they are closed.
- If you use your own reverse proxy, copy the parts for `/app` and `/s` from the [Caddyfile](../Caddyfile), or use [apache.conf](https://github.com/freeink-app/freeink-web/blob/main/docs/apache.conf). `/app/` and `/v1` must have the same address, and nothing on the way may rewrite these pages, add scripts, or keep more than their `Cache-Control` allows: only files in a folder named after its hash, which never change.

## Settings

All configuration uses environment variables. See [.env.example](../.env.example) for a template.

| Variable | Default | Description |
|---|---|---|
| `FREEINK_DATA` | `data` | Data directory |
| `FREEINK_BIND` | `127.0.0.1:8080` | Listen address |
| `FREEINK_REGISTRATION` | `invite` | `invite`, `open`, or `closed` |
| `FREEINK_QUOTA_MB` | 2048 | Storage quota per account (includes history) |
| `FREEINK_LINKS` | `on` | Set to `off` to disable share links |
| `FREEINK_BEHIND_PROXY` | 0 | Set to `1` if a reverse proxy supplies the client IP |
| `FREEINK_KEEP_ALL_HOURS` | 24 | How long to keep one version every 5 minutes (all replaced versions are kept during the first hour; before 0.3.0 all versions were kept for this entire window) |
| `FREEINK_KEEP_HOURLY_DAYS` | 7 | How long to keep one version per hour |
| `FREEINK_KEEP_DAILY_DAYS` | 90 | How long to keep one version per day |
| `FREEINK_KEEP_LARGE_DAYS` | 14 | How long to keep one daily version for Word file versions adding more than 1 MB on their own (no hourly tier; shared images do not count toward this) |
| `FREEINK_KEEP_DELETED_DAYS` | 30 | How long deleted notes remain recoverable |
| `FREEINK_BACKUP_TO` | none | Backup destination folder or `s3://bucket/folder` |
| `FREEINK_BACKUP_HOURS` | 24 | Interval between automatic backups |
| `FREEINK_BACKUP_KEEP_DAYS` | 35 | How long backup snapshots and objects are retained (minimum 2 days) |
| `FREEINK_OBJECTS` | inside `FREEINK_DATA` | Optional separate folder or `s3://bucket/folder` for encrypted objects |
| `FREEINK_METRICS_BIND` | off | Listen address for Prometheus metrics, e.g. `127.0.0.1:9090` |
| `FREEINK_LOG` | `info` | Log level: `error`, `warn`, `info`, or `debug` |

S3 destinations require `AWS_ENDPOINT_URL`, `AWS_ACCESS_KEY_ID`, and `AWS_SECRET_ACCESS_KEY` (and `AWS_REGION` for some providers). Prefix these with `BACKUP_` to apply them only to backups.

## Backups

Keeping devices updated across the cloud is **not** a backup: deleting a note on one device deletes it everywhere. Configure `FREEINK_BACKUP_TO` or run backups on your own schedule:

```sh
freeink-cloud backup /mnt/other-disk/freeink
freeink-cloud backup s3://bucket/freeink
```

- Always store backups on a separate disk, ideally offsite. The `backup` volume in `compose.yaml` lives on the same disk—use a mounted second disk or S3 instead.
- Backups contain a database snapshot per run and each object once. The initial backup takes longer; subsequent runs only copy new objects.
- All snapshots from the last 2 days are kept, plus one daily snapshot for up to 35 days.
- Everything inside a backup is encrypted except usernames, device names, sizes, and timestamps. Backups contain no active sessions, so they cannot access accounts.
- If your provider supports it, give backups a key without delete permission. The server will log that old backups could not be deleted, which is harmless. Use bucket lifecycle rules to expire old snapshots, but **never delete files under `objects/`**, because older objects may still be referenced by the newest snapshot.
- Backups keep one version every 5 minutes of a page rather than every individual edit from the last hour.
- **One backup destination per server.** A server refuses to write into another server's backup (such as the one it replaced). Restore the existing backup first. If ownership of an unexpected snapshot cannot be verified, the backup halts—check the disk/bucket and latest database snapshot before retrying.
- Failed backups are retried after one hour. If some objects are missing or corrupted on the server, the backup saves everything else and reports that it is incomplete.

**Self-hosting backups at home** requires no cloud provider: run an S3-compatible server on a small home machine, such as [versitygw](https://github.com/versity/versitygw).

- Restrict access to a private network such as Tailscale or WireGuard. If the main server dies, the replacement must join that network before restoring.
- **The root key of a self-hosted S3 gateway can delete everything**, and anyone who compromises the main server has that key. Keep out-of-band copies the key cannot touch (VM snapshots or a daily copy into a separate folder) and check periodically that they succeed.
- Start `versitygw` with `--keep-alive`. Without it, every object opens a new connection, roughly doubling transfer time over a network.
- `versitygw` stores plain files on disk, so you can restore locally without the S3 server or keys by mounting the folder containing `db` and `objects` with `-v <folder>:/backup:ro` and running `restore /backup`.
- If the home machine is offline, FreeInk Cloud keeps running and logs the failure every hour. `/health/backup` returns `503` after two days. Once it comes back online, backups resume automatically.

Once a week, the server verifies every object in its data folder and re-fetches missing or damaged ones from the backup. `freeink-cloud check` runs that check immediately. Once a day, it checks whether any object is missing from the backup and re-uploads it. `freeink-cloud check <place>` verifies an entire backup—including its database—and reports anything missing. Still, test restoring periodically: an untested backup is not a real backup.

## Restore

Restoring requires an empty data folder. Never overwrite your existing data folder before verifying the restored copy.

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

By default this restores the newest snapshot. Use `restore <place> db/<time>.db` to restore an older one. If a restore is interrupted, re-run it with the same destination—existing objects are verified before reuse (on S3, this reads each full object).

After a restore, all devices must sign in again, and all share links are gone. They automatically detect that the server was restored from a backup and re-upload anything missing from the server. Only notes that no device still has can be lost. If any objects were missing from the backup, the command prints how many and restores everything else.

**Never restart a server directly on an old data folder** (such as a raw disk snapshot). Devices cannot tell the folder rolled back and may mistake old pages for current ones. If a snapshot is all you have, stop the server and run `freeink-cloud repair` before starting it again. `repair` also handles objects that are lost and unavailable in any backup, prompting devices to compare everything and re-upload what they have.

When an object cannot be recovered, `repair` drops the revisions that require it. If a read fails or the configured backup has no database snapshots, `repair` stops before removing anything and names the problematic file. Verify the disk is mounted or the bucket is reachable and try again. If only that single file is corrupted, move it aside first.

## Move

**Moving an account to another server.** Your notes live on your devices, so transfer them from there:

1. Update FreeInk on every device, open it, and wait until it says "All notes are in the cloud". Any device left behind may re-upload items that were deleted since.
2. On the first device, turn the cloud off and create an account on the new server. All notes, files, and pictures will be uploaded there.
3. On each remaining device, turn the cloud off and sign in to the new account. Matching notes will not be duplicated.
4. Once everything appears on the new server, delete the account on the old server.

Old version history and deleted notes are not transferred. The test simulator verifies this flow with three devices and compares every note.

**Moving the entire server to another machine.** Stop the server, copy the data directory (the `data` volume) and `.env`, start it on the new machine, and update your DNS records. Users will not need to sign in again. **Never start the old server afterward.** Alternatively, restore a backup on the new machine, in which case all users must sign in again.

## Upgrade

```sh
docker compose exec server freeink-cloud backup
git fetch --tags && git checkout v<number>
docker compose --profile tls up -d --wait --force-recreate
```

Without `--force-recreate`, Caddy keeps running with the old `Caddyfile`. The same goes for changes of your own to that file.

**Get release notifications:** on [GitHub](https://github.com/freeink-app/freeink-cloud), select *Watch → Custom → Releases* to receive email alerts. Security fixes are clearly noted in release descriptions—install those promptly.

If a release migrates the database, the server saves `before-migration-<number>.db` in the data folder first. Older FreeInk versions remain compatible with newer servers for at least 12 months.

To roll back: stop the server, move `freeink-cloud.db`, `freeink-cloud.db-wal`, and `freeink-cloud.db-shm` aside, rename the migration backup to `freeink-cloud.db`, check out the previous tag (`git checkout v<number>`), and run the same `docker compose` command. Devices will re-upload any changes made after that snapshot. What only the server had is lost: older versions from that time, sessions of devices that signed in since, and all share links.

## If somebody broke in

This is for a server that somebody else could change, and also for a stolen Cloudflare or DNS account, because whoever has that can serve a fake page at your address. If you are not sure, act as if it happened.

**Notes leak through a leaked password, not through the server.** Breaking into the server does not open them, because they are encrypted. The server never gets a password, and has the keys only locked with it. Somebody who copies everything gets encrypted notes and what [you can see yourself](#what-you-can-see-and-protect). Only a weak password is at risk then, because they can try to guess it on their copy.

**A fake page is how a password can leak.** Somebody who controls the server or its address can replace [the web version](#the-web-version) with a page that steals. Then only those who use that page are affected: it gets the password they type, or the key if they are signed in already, and only with that their notes. The same goes for a shared note that is opened on a fake page. Who uses only the desktop app never loads such a page.

**1. Turn it off** with `docker compose --profile tls down`. Deleting only the web version is not enough, because they can put it back. FreeInk keeps working on every device. If only the Cloudflare or DNS account was stolen, get that back first, and turn off everything that leads to your address until then.

**2. Start again on a clean machine.** Do not clean up the old one, and keep it switched off.

- Use new SSH keys and new keys for the backup storage. Change the passwords of your hosting, DNS and Cloudflare accounts, and turn on two-factor sign-in.
- [Restore](#restore) a backup from before the break-in. This ends all sessions, share links and invitations, and turns `/admin` off. The devices send what is missing.
- Download the web version again and compare its SHA-256, or leave it out.

**3. Tell your users at once,** not only when everything runs again: what happened, since when, and what they have to do. The logs do not say who used the web version, so tell everybody. Depending on where you live, the law may also ask you to report it.

- **Who only used the desktop app and has a strong password** signs in again.
- **Who used the web version while it may have been fake, or has a weak password, needs a new account.** A new password is not enough: the key of the notes stays the same for the whole life of an account. Send them an invitation. They open the desktop app, wait until all notes are on that computer, and follow [Moving an account](#move) with a new password and on the same server. They also change the old password wherever else they use it.
- **What was read stays read.** Whoever had passwords or other secrets in their notes should change those, too.

## Monitoring

- `/health/live` returns OK while the process is running. `/health/ready` checks the database and disk and requires at least 512 MB free. Below 512 MB, uploads are refused; below 256 MB, all changes except deletions are refused so the database never runs out of space.
- `/health/backup` returns `200` if the last complete backup is less than two days old, and `503` otherwise (also `503` if objects are lost and missing from backups—run `check` to inspect and `repair` to recover).
- **Set up external alerts** with any uptime monitoring service: monitor `/health/ready` (server down or disk nearly full) and `/health/backup`. Both endpoints are public and expose nothing else.
- `/metrics` exposes Prometheus metrics: request counts and latency by route, account counts, bytes used, free space, and `freeink_last_backup_seconds`.
- Logs are written as JSON to stderr (Docker keeps up to 50 MB). They contain routes, status codes, and timings—never usernames, IP addresses, or note content. Rate-limited requests appear only in metrics. If the system clock jumps by more than a month, the server logs a warning and pauses cleanup for a day until you fix the clock. Users can report the `x-request-id` header of a failed request for troubleshooting. `Caddyfile` also disables error logging because Caddy's default error logs include client IP addresses.

## What you can see and protect

As an administrator, you can see usernames, device names, note and page counts, sizes, modification timestamps, and which notes are shared by link. You cannot see titles, text, ink, or attached files. Anyone with access to the disk sees the same metadata. Depending on your jurisdiction, this metadata may still count as personal data.

Only one server process may use a data folder at a time (a second process will refuse to start). Running multiple server instances against the same folder is not supported. See [DESIGN.md](DESIGN.md) for benchmarks—a single instance comfortably handles thousands of users.
