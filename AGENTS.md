# Rules for AI agents and contributors

Read [docs/DESIGN.md](docs/DESIGN.md) before changing code: it says what is built and why. [docs/PROTOCOL.md](docs/PROTOCOL.md) is the contract with every client, [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md) the one with every administrator. Update these documents with the code, instead of adding new ones. The README and SELF-HOSTING.md have a Vietnamese translation (`.vi.md`): change both.

## What must stay true

- FreeInk works completely without this server. A failure here never blocks writing and never loses a note.
- Nothing that a user wrote goes away silently. What cannot be merged goes to the history, and the user is told.
- The server cannot read notes. Keys, titles, content, tokens, user names and addresses never get into a log.
- The server decides who may do what, by the session alone. Never trust an id, owner or time from a client.
- Protocol 1 is frozen. [PROTOCOL.md](docs/PROTOCOL.md) says under "Versions" what may still be added.
- Old clients keep working with a newer server. Clients keep the fields and items that they do not know.
- Everybody can host it with the same code and without a service that costs money.

## Keep the product small

The server keeps encrypted notes in sync, with their history, backups and share links. It is not a platform for anything else.

- Start from a real need of somebody who writes or hosts, and say which. Not because another service has it.
- First fix or simplify what is there. Then build the smallest version. If a client can do it without the server, it belongs there.
- Prefer a good default to a new setting, command or page. Hosting stays one command, and an update needs no manual steps if possible.
- Count the cost for years: what is in the protocol or the database stays, and old clients, backups, administrators and two languages depend on it. If the cost is larger than the use, say so and suggest something smaller.
- The owner decides what is added or taken away. Suggest ideas of your own instead of building them.

## Codebase maintainability

- Prefer simplicity over cleverness. Reuse what is there before adding something new.
- Remove obsolete code when replacing it.
- No unnecessary abstractions, wrappers, dependencies or speculative features.
- Keep modules focused, with clear boundaries between protocol (`wire`), storage (`db`, `objects`), authentication (`accounts`), business logic (`sync`, `upkeep`, `backup`) and HTTP (`http`).
- Keep files under about 600 lines, but do not make many tiny ones.
- Fix root causes, not symptoms.
- Every change of behavior needs a regression test. Prefer extending one that is there.
- Explain a significant increase in code, dependencies or complexity.
- Optimize only after measuring, and report the numbers before and after.
- Maintainability is a core requirement. **The goal is less unnecessary complexity, not fewer lines of code.**

## Clean up from time to time

After a few releases, or when the owner asks, look over the whole repository. Do it as its own work, never inside a feature or a fix.

- **Look first.** List what costs time or causes bugs, worst first, with the file and the reason. No finding is a good result, too. Small safe ones can be fixed at once, the owner decides about larger ones.
- **Remove before you rearrange:** dead code, second copies, options and dependencies that nothing needs, and `shortcut:` comments whose limit is reached. Search the whole repository for uses first, also tests, scripts, workflows and names in text.
- **Simplify** where the code is harder than its job. Split a file only if it does two jobs.
- **Move code between modules or change the architecture** only for a problem that exists now, such as two places that must always change together. Taste, age and length alone are no reasons.
- **Nothing changes for the user.** Protocol 1, old clients, released migrations, test vectors and backups keep working, even where the code for them looks unused here. If no test covers what you touch, write one first. Run the test with several devices on other seeds after a change to merging, syncing or a library, and measure when speed or memory could change.
- One kind of change in each commit, and the documents with it. Say what became simpler. If nothing did, leave it as it was.

## Where things are

- `crates/freeink-sync` (MIT): messages, encryption, merging and the client's side. No network, database or threads.
- `crates/freeink-library` (MIT): `freeink.db` of the desktop app as the library of a client. Tables and triggers are in `schema.rs`.
- `crates/freeink-cloud` (AGPL-3.0): the server and its commands.
- `crates/freeink-cloud/tests/devices`: several devices with random edits, a bad network and crashes. It compares `freeink-library` with a library in memory at every step. Run it with other seeds after every change to merging, syncing or either library: `SEEDS=100..200 cargo test --test devices`.
- `Caddyfile`, `compose.yaml` and `tests/web.sh`: the proxy, which also serves the web version at `/app/`. That is made in the repository `freeink-web`.
- A shortcut with a known limit has a comment `shortcut: <the limit>, <when to change it>`.

## Before a commit

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

- Work on a branch. Merge only when CI is green. Versions follow SemVer.
- A release: set the version in `Cargo.toml`, `Cargo.lock` and `compose.yaml`, merge, and push the tag `v<version>`. CI then tests, publishes the image and makes a GitHub release, which tells all administrators. Its text is that of the tag, so write into it what they have to know. A published version never changes.
- When GitHub shows the release as Latest, run `update-cloud.sh` of the repository `freeink`. It opens a pull request in `freeink` and one in `freeink-web` that move them to the new version, and each merges itself when its CI passed. Running it again does no harm.

  ```sh
  gh api repos/freeink-app/freeink/contents/update-cloud.sh -H 'Accept: application/vnd.github.raw' | bash
  ```

  Give the owner the links of both. If the new version needs other changes in the app or the web version, write down which ones, and do not change those repositories yourself.
- **A Mac for releases.** No job here needs macOS, so do not add one only to use the Mac of the owner. If a release ever needs one, tell the owner first and copy the way of FreeInk desktop (`.github/huys-mac.sh` and "A Mac of our own" in `docs/GITHUB-RELEASES.md` there): start it just before the release, for one job, as the user `freeink-build`, and check afterwards that the runner and the variable `RELEASE_MAC` are gone and the folder of the job in `/private/tmp` is deleted. Never for pull requests, never left running, and nobody approves a pull request of a stranger meanwhile.
- Build steps and images are named by their exact hash. Dependabot suggests newer ones every month, and `audit.yml` looks for known holes every week.
- Administrators do not build the server themselves. A security fix in a library, in Rust or in the base image needs a release, too.
- Never change a database migration, a test vector or a place in an encryption that was released. Add a new one.
- No secrets in the repository. `.env.example` has placeholders only.
- Ask the owner before anything that costs money or is public: deploying, DNS, email, publishing images, changing the license, the note format or the FreeInk repository.
