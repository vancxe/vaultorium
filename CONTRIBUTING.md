# Contributing

Vaultorium is a Rust workspace with four crates:

- `crates/vaultorium` — the MCP router (HTTP and stdio), authentication, OAuth, and the worker supervisor.
- `crates/vaultorium-core` — the on-demand worker that performs vault and memory operations.
- `crates/vaultorium-memory` — the SQLite-backed memory engine, plus an evaluation suite behind the `eval` feature.
- `crates/vaultorium-types` — shared configuration, tool names, and types.

## Build and test

Rust 1.89 or newer, edition 2024.

```bash
cargo build --locked --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
```

Build the worker binary before running the transport tests when you change `crates/vaultorium-core`; the stdio tests spawn the built binary rather than linking the crate:

```bash
cargo build -p vaultorium-core --all-features
```

## Verification gates

Every change must pass all of these. None of them replaces another: the formatter, the linter, the tests, the release build, and the policy checks are separate contracts.

| Gate | Command |
|---|---|
| Formatting | `cargo fmt --all -- --check` |
| Lints | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| Tests | `cargo test --workspace --all-features --locked` |
| Release build | `cargo build --locked --release --workspace` |
| Documentation and code parity | `bash scripts/check-docs.sh` |
| Publication hygiene | `bash scripts/check-publication.sh` |
| Dependency policy | `cargo deny check advisories bans licenses sources` |
| Evaluation suite | `cargo run --locked --release -p vaultorium-memory --features eval --bin vaultorium-memory-eval -- quick` |

## Rules

1. **Markdown is authoritative and the index is disposable.** Every derived value must be rebuildable from the vault. A change that makes the index the only copy of knowledge is rejected.
2. **Tests are never deleted or weakened.** A removed test needs a replacement that covers strictly more, with the reason in the pull request.
3. **Every defect becomes a permanent test.** A fix without a regression case is incomplete.
4. **Schema changes ship as migrations.** One owner at a time, versioned, and safe to open an older index.
5. **No secrets, host paths, or machine names are published.** `scripts/check-publication.sh` fails on absolute user paths, machine hostnames, and secret-shaped strings. Run it before you commit.
6. **Read tools never write; mutations are reversible or explicitly destructive and documented as such.** On a read-only vault every mutation returns `read_only`.
7. **No third-party source is copied.** Behaviour is specified first, then implemented independently.

## Adding a tool

A new MCP tool is complete only when it has:

1. an explicit argument schema with bounded inputs and a stable error contract;
2. a recorded class: read-only, reversible mutation, or destructive;
3. implementation on the shared service API, with no duplicated retrieval, storage, or business logic;
4. a service-level test with edge cases and a transport-level test that calls it over stdio;
5. a section in `docs/tools.md` — `scripts/check-docs.sh` compares that documentation against the tool names declared in `crates/vaultorium-types/src/lib.rs`, and against the runtime `TOOLS` array that `vaultorium tools` prints.

## Cutting a release

There is no hosted CI. Releases are built and published from a local checkout:

1. Run the gates above and bump `version` in `Cargo.toml`; the tag, the workspace version, and the asset names must agree.
2. Build both binaries for each published triple. The Linux asset builds on Linux; the Windows asset cross-builds with the MinGW toolchain (`rustup target add x86_64-pc-windows-gnu`, `x86_64-w64-mingw32-gcc`):

   ```bash
   cargo build --locked --release -p vaultorium -p vaultorium-core --features semantic
   cargo build --locked --release --target x86_64-pc-windows-gnu \
     -p vaultorium -p vaultorium-core --features semantic
   ```

3. Package them with both files at the archive root:

   ```bash
   tar -C target/release -czf "vaultorium-<version>-<triple>.tar.gz" vaultorium vaultorium-core
   sha256sum "vaultorium-<version>-<triple>.tar.gz" > "vaultorium-<version>-<triple>.tar.gz.sha256"
   ```

4. Publish the tag and attach the assets:

   ```bash
   gh release create "v<version>" --verify-tag --generate-notes \
     "vaultorium-<version>-<triple>.tar.gz" \
     "vaultorium-<version>-<triple>.tar.gz.sha256" scripts/install.sh scripts/install.ps1
   ```

The installers look for exactly those asset names, so keep them stable: the tarball and its `.sha256` for each triple, plus `install.sh` and `install.ps1`, so `.../releases/latest/download/install.sh` always resolves. They verify the checksum when the `.sha256` asset exists, and fall back to a source build when no release asset matches the host.

## Reporting security issues

See [SECURITY.md](SECURITY.md). Do not open a public issue for a vulnerability that is not already disclosed.
