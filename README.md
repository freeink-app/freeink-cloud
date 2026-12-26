# FreeInk Cloud

The optional cloud for [FreeInk](https://github.com/freeink-app/freeink), the free app for handwriting and notes. It keeps your notebooks on all your devices and remembers older versions.

- **Optional.** FreeInk works completely without it, and without a connection.
- **Private.** Notes are encrypted on your device. The server cannot read them, and neither can the people who run it.
- **Nothing gets lost.** Two devices may write on the same page, also offline. Both changes stay. What cannot be merged goes to the history, and you are told.
- **Yours.** Host it yourself with one command and the same code. No other company is needed.

**Status: no released FreeInk can use it yet.** The server works and is tested. The part in the app is written and waits for its review. Do not trust it with your only copy of anything.

## Try it

```sh
docker compose up -d
docker compose exec server freeink-cloud invite
```

or `cargo run --release -- serve`. [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md) has the rest: a domain, backups, restoring and upgrades.

## Documents

- [docs/DESIGN.md](docs/DESIGN.md): what is built and why, and what comes next
- [docs/PROTOCOL.md](docs/PROTOCOL.md): for everybody who writes a client
- [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md): for administrators
- [AGENTS.md](AGENTS.md): rules for contributors

## License

The server is [AGPL-3.0](LICENSE): whoever offers a changed version to others must publish its source. The client libraries `crates/freeink-sync` and `crates/freeink-library` are [MIT](crates/freeink-sync/LICENSE), so every app can use them.
