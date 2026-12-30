[Tiếng Việt](README.vi.md)

# FreeInk Cloud

The optional cloud backend for [FreeInk](https://github.com/freeink-app/freeink), a free app for handwriting and notes. It keeps your notebooks up to date across devices and stores older versions.

- **Optional.** FreeInk works completely without it, including offline.
- **Private.** Notes are encrypted on your device. Neither the server nor its operator can read them.
- **Safe against data loss.** If two devices edit the same page (even offline), both changes are kept. Anything that cannot be merged automatically is saved to version history on the server, and you get notified. Older versions and deleted notes can be restored.
- **Share with anyone.** A link opens a copy of a note without an account. The key is in the link, so the server cannot read it. Links end after 7, 30, or 90 days, or whenever you want. *(Needs FreeInk 1.34 or later.)*
- **Self-hostable.** Run your own instance with one command using the exact same code. No third-party service is required.

**Status: new.** Supported in FreeInk 1.17 and later via **••• → FreeInk Cloud…**. The official FreeInk server is invite-only, and you can request an invitation right inside that window. You can also connect to your own server or one hosted by someone you trust. See the [user guide](https://freeink.huythedev.com/guide.html#cloud) for how to set it up in the app. Keep FreeInk's automatic local backup enabled, and do not rely on any cloud as your only copy.

## Quick start

```sh
docker compose up -d
docker compose exec server freeink-cloud invite
```

To run from source instead: `cargo run --release -- serve`.

For setting up a domain, HTTPS, backups, restores, and upgrades, see [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md).

## Common commands

With Docker, prefix `freeink-cloud` commands with `docker compose exec server`.

```sh
# Start, stop, and logs
docker compose up -d                    # Local only (http://127.0.0.1:8080)
docker compose --profile tls up -d      # With automatic HTTPS via Caddy
docker compose --profile tls down       # Stop the server
docker compose logs -f server           # Follow server logs

# Invitations and accounts
freeink-cloud invite                    # Create an invite code (valid for 30 days)
freeink-cloud invites                   # List open invitations
freeink-cloud uninvite <code>           # Revoke an invitation
freeink-cloud accounts                  # List accounts and disk usage
freeink-cloud quota <user> <MB>         # Set storage quota for an account
freeink-cloud delete <user>             # Delete an account and its server-side notes
freeink-cloud unlink <link>             # End a share link

# Admin web page (/admin)
freeink-cloud admin                     # Enable /admin and print a new password
freeink-cloud admin off                 # Disable /admin

# Backups and maintenance
freeink-cloud backup                    # Run a backup (uses FREEINK_BACKUP_TO)
freeink-cloud restore <path-or-s3>      # Restore a backup into an empty data folder
freeink-cloud check                     # Verify stored objects (repairs from backup if set)
freeink-cloud health                    # Check whether the running server is ready
```

## Documentation

- [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md) ([Tiếng Việt](docs/SELF-HOSTING.vi.md)): deployment, backups, restoring, and upgrades
- [docs/DESIGN.md](docs/DESIGN.md): architecture, design decisions, and known limits
- [docs/PROTOCOL.md](docs/PROTOCOL.md): protocol specification for client implementers
- [AGENTS.md](AGENTS.md): contributor guidelines and rules
- [CONTRIBUTING.md](CONTRIBUTING.md): how to report a problem or send a change
- [SECURITY.md](SECURITY.md): how to report a security hole privately

## License

The server is licensed under [AGPL-3.0](LICENSE): if you offer a modified version to others, you must publish its source code. The client libraries `crates/freeink-sync` and `crates/freeink-library` are licensed under [MIT](crates/freeink-sync/LICENSE) so any app can reuse them.
