# Changelog

Each entry is the release note a downstream project reads before moving its
tag. The contract that makes an upgrade safe is in
[docs/projects.md](docs/projects.md); the SQL surface and its version are in
[docs/rpc.md](docs/rpc.md).

## v0.1.3 - 2026-10-27

Releases only. No API, SQL, or template change.

`v0.1.2` was tagged and pushed before the workflow below existed, so its tag
produces no binaries. This one does. A project on any earlier tag has nothing to
do here.

**Releases.** A `v*` tag now builds `tango-rs.exe` and `tango-api.exe` on
`windows-latest` and attaches them, with the README and both licence files, to a
GitHub Release whose notes are the annotated tag message
(`.github/workflows/release.yml`). Nothing about the crates or the schema: this
is the answer to "how does someone without a Rust toolchain run this". Linux and
macOS are not built yet. A tag pushed before the workflow existed can be
backfilled by running the `Release` workflow from `main` with the tag as input.

**Docs.** The README points at the releases page beside the `cargo build`
instructions, and `docs/projects.md` says what pushing a tag now produces.

**Migrations.** None added. The 25 in `tango-core/migrations.lock` (`0001`-`0025`)
are unchanged.

**Contract version.** `tango_contract_version()` still reports `1.0.0`.

**Breaking changes.** None.

**License.** MIT OR Apache-2.0.

## v0.1.2 - 2026-10-27

Packaging only. No API, SQL, or template change; a project that moved to
`v0.1.1` has nothing to do here.

**Added.** `repository`, `homepage`, and a `readme` on every published crate, so
the crates.io pages link back to this repository and show a README instead of an
empty page. `[workspace.dependencies]` now holds the two internal dependencies
(`tango-core`, `tango-harvest`) at their path and version; members say
`tango-core.workspace = true` and take both from one line.

**Changed.** The release checklist in `docs/projects.md` said a version bump is
"one edit". That is true for a patch bump and not for a minor or major one: the
two versions in `[workspace.dependencies]` are `^`-ranges, so they accept
`0.1.x` but not `0.2.0`, and a stale one fails the build rather than the publish.
The checklist now says which edits a release needs.

**Migrations.** None added. The 25 in `tango-core/migrations.lock` (`0001`-`0025`)
are unchanged.

**Contract version.** `tango_contract_version()` still reports `1.0.0`.

**Breaking changes.** None.

**License.** MIT OR Apache-2.0.

## v0.1.1 - 2026-10-27

Found by building a downstream project against `v0.1.0` and running it: a server
that resolves its own configuration could not hand tango the database URL it had
resolved, and the template's migration story stopped at one table.

**Added.** `tango_core::config::DbConfig::from_url` - a caller-supplied
connection string, reading nothing from the environment. On `tango_api::Config`:
`try_load` (the fallible form of `load`), `with_db` (the caller's database, the
listen address from `HOST`/`PORT`), and `new` (both supplied). All three are
additive. Without them a project had to keep its URL in the process environment
or build its own `ConnectOptions` and re-derive the pool size and timeouts that
`db::connect` exists to own.

**Changed.** `Config::load` still panics when `DB_URL` is missing, which is
right for a binary, but a bad `PORT` now reports the value it could not parse
rather than a bare `expect` message. The profile-name-to-variable-name rule moved
into one function (`profile_key`) so the CLI and the API cannot derive two
different keys from the same word.

**Template.** `templates/project/` records its migrations in its own
`project_migrations` ledger, applying each file in one transaction with its
ledger row, rather than re-running a single file and relying on `IF NOT EXISTS`.
A second change is a new file plus an entry in `MIGRATIONS`. A project that
already copied the template picks the ledger up on its next `migrate` run; the
`CREATE TABLE IF NOT EXISTS` and the ledger check make that a no-op for tables it
has already created.

**Migrations.** None added. The 25 in `tango-core/migrations.lock` (`0001`-`0025`)
are unchanged.

**Contract version.** `tango_contract_version()` still reports `1.0.0`; no SQL
changed.

**Breaking changes.** None. `Config::load` keeps its signature.

**License.** MIT OR Apache-2.0.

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
