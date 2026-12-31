# AGENTS.md

XDCC tooling in Rust. A daemon connects to several IRC networks, indexes the packs that bots announce into SQLite, and serves a web UI to search them. When a user asks for a pack, the daemon relays the bytes from the bot to the browser and keeps no copy.

Read before working:

- `CONTEXT.md`: the project vocabulary. Use these terms in code, stories and commits.
- `docs/adr/`: the decisions that hold today. When one changes, update its record instead of adding one that supersedes it. Git keeps the history.
- `docs/design/`: the design of the web UI.
- The GitHub issue you are working on, with its comments.

## How we work

GitHub issues are the backlog. What's not written there doesn't exist.

- Every change starts from a user story. No story, no code.
- A decision made in chat, review or code goes into the issue, or into an ADR if it is hard to reverse, surprising, and a real trade-off.
- Work found along the way becomes a new issue. It doesn't widen the current one.
- A sprint is a milestone: one goal, at most 5 stories. Finish a story before starting the next.
- Only issues labelled `ready` get picked up.

### Roles

- **Product manager**: writes and orders the stories, answers questions, accepts or rejects the result. Never writes code.
- **Architect**: turns a story into an ordered, file-level plan. Never writes code.
- **Executor**: implements one task of the plan and stays in its scope.
- **Validator**: checks the result against the story's criteria. Never edits.
- **Reviewer**: looks for what the others missed, on the plan and on the diff. Never edits.

If the story is ambiguous, stop and ask in the issue. Don't guess what the user wants.

### Story format

```markdown
As a <specific user>,
I want <capability>,
so that <benefit>.

## Acceptance criteria
- [ ] Given <context>, when <action>, then <observable result>.

**Success signal:** <how we know it delivered value>
**Out of scope:** <what this story does not cover>
**Open questions:** <anything unresolved, or none>

## Technical notes
<optional hints, not a solution>

Blocked by #<n>
```

The story itself is readable by someone who doesn't code. Technical details go in the notes.

Labels: one type (`feature`, `bug`, `chore`, `refactor`), one `priority:*`, and one `area:*`.

### Definition of Ready

- The user and the benefit are clear.
- Every criterion can be tested.
- No open question is left.
- It fits in one pull request.

### Definition of Done

- Every acceptance criterion is met, and covered by an automated test when it can be.
- A bug fix comes with a test that fails without the fix.
- The gate below passes locally and in CI.
- New dependencies are justified in the pull request.
- `README.md`, `CONTEXT.md` and `docs/adr/` match the new behaviour.
- The pull request is reviewed, has no unresolved comment, and closes its issue.
- Follow-ups are filed as issues.

## Gate

Run all of it before every commit:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace --all-features
cargo deny check
```

Nextest doesn't run doctests. Once a library crate has some, also run `cargo test --doc --workspace`.

When the web page changes (`crates/xdcc-daemon/web/`), also test it in a browser. This needs Node:

```sh
cargo build -p xdcc-daemon
cd crates/xdcc-daemon/tests/browser
npm ci --ignore-scripts
npx --no-install playwright-core install --only-shell chromium
node --test
```

The gate needs `cargo-nextest`, and `cargo-deny` 0.22.3 or later: older versions may fail to read the advisory database. `rust-toolchain.toml` pins the Rust version.

## Rust

- Tooling first: rust-analyzer for renames and refactors, then `cargo clippy --fix`, then `cargo fmt`. Edit by hand what they can't do.
- Libraries return typed errors. Binaries may use a catch-all error type and add context.
- No `unwrap`, `expect`, indexing or `panic!` on anything coming from the network, the disk, the database or the configuration. Tests are free to use them.
- No `unsafe` without an ADR.
- Never block the async runtime. Never hold a lock across an `.await`.
- Every spawned task has an owner that can stop it and sees its errors. The daemon shuts down cleanly.
- A relay holds a bounded amount of memory, whatever the file size. A slow reader slows the bot down.
- Every network operation has a timeout. Retries have a limit or a backoff.
- Use types to make bad states impossible: a pack number isn't a bare integer passed around.
- Log with `tracing`. No `println!` outside of the command line client.
- Standard library first, then a crate we already have, then a new crate. No abstraction for a single implementation.
- Comments: 2 lines max, only when the code can't say it.

## Database

- SQLite, with versioned migrations. Never edit a migration that has been merged.
- Uniqueness is enforced by constraints in the schema, not by a read before a write.
- Writes that repeat are upserts, so replaying the same announcement is harmless.
- Queries are parameterised.
- Tests run the real migrations on a temporary database.

## Security

Everything received from IRC or a bot is hostile input. The daemon runs on a public server.

- **File names**: keep only a safe base name before using one in a header, a path or a saved file.
- **Web UI**: names and descriptions come from bots. Always render them as text, never as HTML.
- **Transfer offers**: accept one only from the bot we asked, for a download that is waiting for it.
- **Addresses**: refuse to connect to loopback, private, link-local and other non-public addresses unless the configuration allows it. Tests allow loopback.
- **Sizes**: never relay more than the announced size. Limit line lengths and buffers.
- **Outgoing text**: reject line breaks in anything sent to IRC, so nobody can inject a command.
- **Secrets**: passwords, channel keys and tokens never appear in logs, errors, API responses, tests or issues. Never commit a configuration file with real values.
- **API**: every request needs a valid token, compared in constant time. Listen on loopback by default. Only the static files of the web UI are served without a token.

## Tests

- Automated tests never touch a real IRC network or a real bot. Use an in-process fake server and fake bot on loopback.
- Test behaviour through public interfaces.
- Parsers get tables of real-looking lines, including malformed ones, colour codes and invalid UTF-8. Use made-up names for bots, channels and files.
- Transfers are tested for the cut in the middle, the resume, the wrong size, the bot that goes silent, and the browser that is slow or leaves.
- What the web UI does with browser storage is tested in a real browser.
- No `sleep` to wait for something. Wait for the event, or control the clock.

## Git

- Branch from `main`, one pull request per story, with `Closes #<n>` in its body.
- Conventional commits: `feat:`, `fix:`, `refactor:`, `test:`, `docs:`, `chore:`, `build:`, `ci:`.
- Small atomic commits. Each one compiles and passes the gate.
- Commits, pull requests and code comments don't mention the tools used to write them.
- Never reference code by line number. Name the symbol.
