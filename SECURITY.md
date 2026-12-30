# Security

## Report a hole

**[Report it privately on GitHub](https://github.com/freeink-app/freeink-cloud/security/advisories/new).** Only the maintainers see it. Please do not write about it in an issue or a pull request before there is a fix.

Say which version you use and how you run it, what somebody could do with the hole, and the steps to see it. Use accounts and notes that you made for this. Never send real notes, passwords, recovery codes or tokens.

You get an answer there. There is no reward in money.

## Test on your own server only

[One command](README.md#quick-start) starts a server on your computer. Do not test on the public server of FreeInk or on one that belongs to somebody else, and do not touch the data of other people.

## What counts

The worst holes in this server are those that let somebody:

- read notes, keys or passwords. They are encrypted or never sent, so not even the operator or somebody with a stolen disk or backup should be able to
- read, change or delete the data of another account
- use the admin page at `/admin` without its password, or do more there than it is made for
- open more with a share link than the copy it was made for, or open that copy after the link has ended

The limits that are known already are in the design, with their reasons: [threats](docs/DESIGN.md#6-threats-and-limits), [encryption in a browser](docs/DESIGN.md#5-encryption), [server and clients](docs/DESIGN.md#14-known-limits) and [share links](docs/DESIGN.md#16-links-to-a-copy). If one of them is worse than it says there, please report it.

A hole in the desktop app belongs in [its own repository](https://github.com/freeink-app/freeink/security/advisories/new), one in the web version [there](https://github.com/freeink-app/freeink-web/security/advisories/new).

## Which versions get fixes

Only the [latest release](https://github.com/freeink-app/freeink-cloud/releases/latest). A fix comes as a new release, and its text says so. A server does not update itself: if you run one, [Upgrade](docs/SELF-HOSTING.md#upgrade) says how to hear of releases and install them.
