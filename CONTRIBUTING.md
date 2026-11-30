# Contributing

> **Fork notice.** This repository is a fork of [herdrdev/herdr-core](https://github.com/herdrdev/herdr-core). Report bugs of the fork and ask for features in the [issues of the fork](https://github.com/ryg40/tenant-herdr-core/issues). Report a security flaw of the fork through its [private vulnerability reporting](https://github.com/ryg40/tenant-herdr-core/security/advisories/new). A flaw in upstream code goes to upstream, as [SECURITY.md](SECURITY.md) says.

Discuss bigger changes in an issue before writing a PR. Keep PRs small and add tests for behavior changes.

Core is an agent-neutral terminal runtime, not a multiplexer. We don't add per-agent integrations or hooks. Agent status comes only from OSC 7501; see [core's status docs](schema/README.md#status). Agent-specific status support belongs in the program or its integration, not core.

## Setup

Install Rust (CI pins 1.95.0), Zig 0.16.0, [just](https://just.systems/), and a C linker/toolchain for your OS. On Windows, use the MSVC toolchain and Git for Windows' `sh`.

```sh
rustup component add rustfmt clippy
cargo install cargo-deny --locked
git submodule update --init --depth 1
```

On Linux and macOS, also install the target used to type-check Windows code:

```sh
rustup target add x86_64-pc-windows-msvc
```

## Checks

```sh
cargo build --locked -p herdr-core
just check
just docs-check
```

`just check` runs formatting, cargo-deny, clippy, and the full test suite. `cargo test --locked` runs just the tests. On Windows, use `just test` to fetch the pinned ConPTY before testing. Tests use isolated sessions; don't point them at a running core.

Keep OS-specific code behind `platform/` and its shared interface, without `cfg` branches in shared code. See [AGENTS.md](AGENTS.md) for the project rules.

After changing dependencies, run `just notices` (Unix; needs `jq`) and review the generated licenses. Keep the [non-Cargo notices](distribution/notices/README.md) current too. `just notices` also records the SHA-256 of each input of the notices in `distribution/notices/inventory`; a test fails when an input changes and the inventory does not. `hc --licenses` and every upstream release archive carry these texts.

The fork publishes source snapshots on `main` and has no releases. A snapshot replaces the tree of `main`, so the fork takes a change into its development branch and does not merge a PR into `main`.

Upstream's own process: PRs target `master`, and only the upstream maintainer publishes releases.
At release time, upstream writes what users will notice in CHANGELOG.md under the version being released.
