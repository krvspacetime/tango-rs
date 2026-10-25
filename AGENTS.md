# Rust disk-space rules for agents

The developer's laptop has **very little SSD space**. Growth of `target/` is the main problem, but wiping it is not the fix: the developer then waits on full rebuilds. Your job is to keep `target/` small **and** keep compiled dependencies cached. Follow these rules in every task in this repo.

## Never do these (unless the user explicitly asks)

- **Bare `cargo clean`.** It deletes every compiled dependency. Use `cargo clean -p <crate>` for a single package.
- **Extra build directories.** No `--target-dir`, no `CARGO_TARGET_DIR` overrides, no copying the repo elsewhere to build it.
- **Extra artifact sets.** No `--release`, `--all-features`, or additional target triples. Each one produces another full set of artifacts.
- **Toolchain switching.** No `cargo +nightly`, `rustup toolchain install`, or `rustup override`. Every toolchain has its own artifacts and its own multi-GB install.
- **Dependency churn.** No `cargo update` and no version bumps. New versions leave stale artifacts and force dependency rebuilds.
- **`cargo doc` without `--no-deps`.** Dependency docs are large.
- **Installing tools** (`cargo install ...`). Tell the user what is missing instead.

## Prefer the cheapest command that answers the question

- Use `cargo check` instead of `cargo build` to verify that code compiles.
- Run the narrowest test (`cargo test <test_name>`) instead of the whole suite when checking one change.
- Use the default dev profile for `cargo run`.
- In a workspace, **pick one invocation style and keep it for the whole session**. Mixing `-p <crate>` with `--workspace` makes Cargo unify features differently, so the same dependency can be compiled twice and both copies stay on disk. Follow whatever the repo's docs, CI, or scripts already do. If nothing dictates it, run from the workspace root with `--workspace`.

## Keep the build graph small

- Do not add dependencies casually. Prefer `std` or crates already in `Cargo.lock`. When a new one is needed, use `default-features = false` and enable only the features required, and mention the new dependency in your summary.
- Each top-level file in `tests/` becomes its own statically linked binary. Add new integration tests to an existing test binary (or a `tests/<name>/main.rs` with modules) rather than creating new top-level files. The same applies to `examples/` and `src/bin/`.

## Project configuration to verify

Check the **workspace root** `Cargo.toml`. If the following is missing, propose adding it and wait for approval; do not change it silently:

```toml
[profile.dev]
debug = "line-tables-only"   # backtraces keep line numbers; far smaller artifacts

[profile.dev.package."*"]
debug = false                # no debug info for third-party dependencies
```

Notes:

- `[profile.*]` sections only work in the **root** manifest. Cargo ignores them in workspace members.
- A virtual workspace needs `resolver = "2"` (or `"3"`) set explicitly.
- If the user is actively using a debugger, ask before reducing debug info.

Optional extras to suggest only if the user wants more savings: `incremental = false` in `[profile.dev]` combined with `sccache` (set `SCCACHE_CACHE_SIZE`), or `build.build-dir` pointed at another drive (Cargo 1.91+).

## Measure and trim

- **Size cap: 5 GB** for `target/` (the user may edit this number).
- Check the size with `du -sh target` before and after any large build step.
- At the end of a task, if `target/` is over the cap:
  1. Run `cargo sweep --dry-run --maxsize 5GB` and review the output.
  2. Run `cargo sweep --maxsize 5GB`. It removes the oldest artifacts first, so recent dependency builds survive.
  3. Run it **once, from the workspace root**. Do not run it per member.
- If `cargo-sweep` is not installed, tell the user and stop. Do not install it.
- In your final summary, state the size of `target/` and anything you swept.
