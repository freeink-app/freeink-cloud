# Contributing

Thank you for helping. You do not need to write code for it.

- **Something is wrong?** Open an [issue](https://github.com/freeink-app/freeink-cloud/issues). Say what you did, what happened, and which version you run and how. An issue is public: before you paste a log or the output of a command, take out user names, addresses, tokens, invitations and share links.
- **You found a security hole?** Report it [privately](SECURITY.md), not in an issue.
- **You miss something?** Open an issue and say what you need it for. The server [stays small](AGENTS.md#keep-the-product-small), so not every good idea gets in.

## Change the code

1. For more than a small fix, open an issue first, so that no work is for nothing.
2. Read [AGENTS.md](AGENTS.md). It has the rules, which are the same for people and AI agents, says where things are, and lists the [commands to run before a commit](AGENTS.md#before-a-commit).
3. Open a pull request to `main` with one subject. Say what changes for people who use or host the server, and what you tried.

The checks on GitHub start only after the maintainer has approved them, so they may wait for a while. Do not raise the version: that belongs to a release.

The [desktop app](https://github.com/freeink-app/freeink) and the [web version](https://github.com/freeink-app/freeink-web) have their own repositories.

## License

What you contribute is under the license of the part that you change: [MIT](crates/freeink-sync/LICENSE) for `crates/freeink-sync` and `crates/freeink-library`, [AGPL-3.0](LICENSE) for the server and everything else.
