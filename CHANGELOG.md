# Changelog

Each entry is the release note a downstream project reads before moving its
tag. The contract that makes an upgrade safe is in
[docs/projects.md](docs/projects.md); the SQL surface and its version are in
[docs/rpc.md](docs/rpc.md).

## v0.1.0 - 2026-10-26

First release.

**Crates.** One workspace, four crates, one dependency direction:
`tango-rs` and `tango-harvest` depend on `tango-core`; `tango-api` depends on
`tango-core` only, so serving the corpus never compiles a harvester.
`templates/project/` is a copy-out downstream project.

**Migrations.** None added relative to the 25 already in
`tango-core/migrations.lock` (`0001`-`0025`). The lock is current, so a fresh
database and a deployed one replay the same sequence.

**Contract version.** `tango_contract_version()` reports `1.0.0`.

**Breaking changes.** None; this is the first tag. There is no earlier version
to upgrade from.

**Dependencies.** No dependency versions moved for this release; `Cargo.lock`
changed only to add the local `project-template` package.

**License.** MIT OR Apache-2.0.
