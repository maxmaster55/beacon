# Contributing to Beacon

Thanks for helping. Beacon is a home router manager that runs as a privileged daemon, so
changes are held to a simple bar: small, readable, and checked.

## Before you start

- For anything bigger than a fix, open an issue first and say what you want
  to change and why.
- Security problems go to [SECURITY.md](SECURITY.md), not to a public issue.

## Build and check

You need a stable Rust toolchain (and `trunk` for the web frontend; see the
README's *Build and run*).

```sh
cargo test --workspace
python3 scripts/check-net-server.py   # end-to-end, against beacond --demo
cargo fmt --all --check
cargo clippy --workspace --all-targets
```

A pull request should keep all of these green and add a test (a unit test,
or a check in `scripts/check-*.py`) for the behaviour it changes.

## Style

- Plain, short names; comments say *why*, not *what*.
- Anything that reaches a shell, a config file or the file system takes its
  input through the existing validators; add one rather than trusting input.
- When a WebSocket or HTTP message changes shape, bump `VERSION` in the
  proto crate and update [docs/api.md](docs/api.md).

## Releases

1. Raise the version in `Cargo.toml`, run `cargo update --workspace`, write
   what is new in `docs/releases/v<version>.md`, and merge that. The pull
   request builds the release files once, without publishing them.
2. Open [Release](https://github.com/maxmaster55/beacon/actions/workflows/release.yml)
   under Actions and press **Run workflow**. It builds `main`, tags it, and
   publishes the release with its files and notes. Every installed Beacon
   offers it within a day.

A release published by hand without its files gets them the same way, a few
minutes later.

## Licence

By contributing you agree your work is released under the project's
[MIT licence](LICENSE).
