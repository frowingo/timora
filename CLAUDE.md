# Timora

A desktop client for SQL and NoSQL databases, written in Rust with GPUI Kit.
It should feel as plain as Azure Data Studio and never freeze or crash.

## Start here

1. `docs/roadmap.md`: what is done and what comes next.
2. `docs/architecture.md`: crates, boundaries and the rules that keep the UI responsive.
3. `docs/decisions/`: why things are the way they are. Read before reversing one.

## Commands

```sh
cargo run                                              # start the app
cargo test --workspace --features timora-app/driver    # all tests
cargo clippy --workspace --all-targets --features timora-app/driver -- -D warnings
cargo fmt --all
```

Use the same `--features` for tests and Clippy; changing features rebuilds
dependencies. To see a UI change in the running app, see `docs/development.md`.

On Linux, run `scripts/setup-linux.sh` once first.

## How we work

Most work is done by cloud agents, one at a time. The owner builds the result
on a Mac and may push corrections, so read the recent commits before starting.

- Take the next unchecked steps in `docs/roadmap.md`. Keep one pull request to
  one step, or a few small related ones.
- Work on the shared branch `feature/v0.1`. Do not open a branch per task.
  Never rewrite its history.
- Changes reach `master` through a pull request from that branch. If one is
  still open, add to it. Do not push to `master`, and leave merging to the owner.
- After a merge, merge `origin/master` into the branch before continuing.
- Never claim a check you could not run. List what still needs a Mac under
  "Check on macOS" in the pull request: the window, menus and the keychain.
- Leave the repository ready for an agent with no memory of this session: what
  it needs to know belongs in `docs/`, not only in the pull request.

## Rules

- Database work never runs on the UI thread, every query can be cancelled, and
  results have a row limit. Details in `docs/architecture.md`.
- Passwords and tokens live in the system keychain only. Never put them in
  files, logs, error messages or tests.
- No `unwrap`, `expect` or `panic!` outside tests. A failed connection or query
  is an error the user sees, not a crash.
- Before writing UI, read the `gpui-kit` and `gpui-kit-design-guides` skills.
  Check signatures in the pinned version's source, not from memory.
- Code, comments, docs and interface text are in English.

## Finishing a change

- Run the tests, Clippy and format commands above.
- Look at the running app after a visible change, if the machine has a display.
- Update `docs/roadmap.md` when a step is finished.
- Add a file to `docs/decisions/` for a choice that would be costly to reverse.
