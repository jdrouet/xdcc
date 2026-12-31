# xdcc

Tools to find files offered by bots on IRC and download them:

- a daemon that stays connected to several IRC networks and channels, and indexes the announced packs in SQLite,
- a web UI to search the index and download packs through the browser. The server keeps no copy of the files.

Nothing is usable yet. The work is planned in the [issues](https://github.com/jdrouet/xdcc/issues) and [milestones](https://github.com/jdrouet/xdcc/milestones).

## Contributing

Install [rustup](https://rustup.rs), [cargo-nextest](https://nexte.st) and [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), then run the gate from [AGENTS.md](AGENTS.md#gate).

- [AGENTS.md](AGENTS.md): how we work, definition of done, code rules
- [CONTEXT.md](CONTEXT.md): vocabulary
- [docs/adr](docs/adr): decisions

Only download files you have the right to get.
