# Changelog

Each entry is the release note a downstream project reads before moving its
tag. The contract that makes an upgrade safe is in
[the README](README.md#using-tango-rs-in-another-project); the SQL surface and
its version are in [docs/rpc.md](docs/rpc.md).

## v0.3.1 - 2026-12-05

**Docs.** The README no longer says the crates are unpublished, and the
downstream example now shows the crates.io versions alongside the git-tag pin.
No code, migration, or contract change from v0.3.0.

## v0.3.0 - 2026-12-05

**Added.** `GET /videos/{id}/chapters` accepts `page` and `page_size` (default
200, max 500) and returns `total`, `page`, `page_size`, and `pages` alongside the
page's `count` and `chapters`. A page past the end is a 200 with an empty list,
not a 404. The unpaged `ChaptersService::for_video` still returns the whole list;
the paged entry point is `for_video_page`.

**Migrations.** None added. The 27 in `tango-core/migrations.lock` are unchanged
from their release hashes.

**Contract version.** `tango_contract_version()` is unchanged - no SQL function
changed, so the bump rule in [docs/rpc.md](docs/rpc.md) is not triggered.

**Breaking changes.** None for HTTP callers. `ChapterList` gains four fields,
which is additive on the wire but requires a Rust caller that constructs the
struct literally to add them. `for_video` keeps its signature.

## v0.2.4 - 2026-12-05

**Changed.** `tango-rs categorize` no longer aborts when the channel has no
Shorts tab. yt-dlp exits non-zero for a channel with no Shorts tab; that is now
treated as "nothing to mark" - a one-line summary and exit 0, the same as a
channel whose Shorts tab is empty. A real listing failure (a consent wall, a
network error) still fails. This matters for callers that run `categorize`
across every harvested channel, where a channel with no Shorts tab is normal
rather than exceptional.

**Migrations.** None added. The 27 in `tango-core/migrations.lock` are unchanged
from their release hashes.

**Contract version.** `tango_contract_version()` is unchanged - no SQL function
changed, so the bump rule in `docs/rpc.md` is not triggered.

**Breaking changes.** A channel with no Shorts tab used to exit non-zero and now
exits 0. The command's arguments and output are otherwise unchanged.

## v0.2.3 - 2026-12-05

**Changed.** `tango-rs chapters` now reads the chapter markers out of the watch
page instead of running a yt-dlp extraction per video, then falls back to yt-dlp
when the page cannot be used (a consent wall, a robot check, or a markup change).
The same chapters are stored - including the untitled 0-second chapter yt-dlp
reports - and the pass is roughly an order of magnitude faster. Set
`TANGO_CHAPTERS_DIRECT=0` to disable the fast path.

**Migrations.** None added. The 27 in `tango-core/migrations.lock` are unchanged
from their release hashes.

**Contract version.** `tango_contract_version()` is unchanged - no SQL function
changed, so the bump rule in `docs/rpc.md` is not triggered.

**Breaking changes.** None. The `chapters` command's flags and output are
unchanged.

## v0.2.2 - 2026-12-02

**Added.** `tango-rs chapters` fetches chapter lists via yt-dlp and stores them in
`public.video_chapters`. A yt-dlp `video`, `playlist`, or `channel` harvest can
also store chapters when `--with-chapters` is passed; the payload already carries
them, so it costs no extra request, and it is off by default. The command
backfills v3-harvested and older videos. Selection is a whole channel, a list of
ids or URLs (`--id` repeated, or `--from-file` as JSON or a plain list), or a
single video. The read API gains `GET /videos/{id}/chapters`, a `has_chapters`
filter on `GET /videos`, and `chapter_count` / `pending_chapter_count` on channel
stats.

**Migrations.** `0027_video_chapters` adds `video_chapters` and
`videos.chapters_status`. Additive only; released migrations stay frozen.

**Contract version.** `tango_contract_version()` is unchanged - no SQL function
changed, so the bump rule in `docs/rpc.md` is not triggered.

**Breaking changes.** None. `TranscriptFilter` is now an alias for the shared
`VideoScope`; the old name still compiles.

## v0.2.1 - 2026-11-12

Packaging only. Nothing about the API, the SQL surface, or the harvester
changed; a project that moved to `v0.2.0` has nothing to do here. It exists
because `v0.2.0`'s release workflow never completed and the tag was published
without binaries.

**Changed.** The release workflow built `x86_64-apple-darwin` on `macos-13`,
a runner label GitHub has retired, so the job queued forever and the release
job never ran. It now builds on `macos-15-intel`, the label that replaced it
(available until August 2027; the Intel architecture retires with macOS 15).
The `v0.2.0` release on GitHub has no assets; use this tag instead.

**Migrations.** None added. The 26 in `tango-core/migrations.lock` (`0001`-`0026`)
are unchanged from their release hashes.

**Contract version.** `tango_contract_version()` still reports `1.0.0` - the
SQL surface is unchanged.

**Breaking changes.** None.

**License.** MIT OR Apache-2.0.

## v0.2.0 - 2026-11-12

**Added.** `public.channels` gains three product-surface columns: `status`
(`draft`/`published`, default `draft`, with `channels_status_check`), `membership_open`
(boolean, default false), and `links` (jsonb, default `[]`, with
`channels_links_is_array` enforcing that it is an array), plus `channels_status_idx`.
They exist so a product embedding tango - reaactmucho - can gate which harvested
channels are surfaced to its users on the same row the harvester writes, instead of
maintaining a parallel side table. The sea-orm `channels` entity gains the matching
fields. `tango-api` selects its columns explicitly, so HTTP responses are unchanged.

**Migrations.** `0026_channels_product_columns` added. The 26 now in
`tango-core/migrations.lock` (`0001`-`0026`) are unchanged from their release hashes.

**Contract version.** `tango_contract_version()` still reports `1.0.0` - the SQL
surface is additive-only.

**Breaking changes.** None. Existing databases apply `tango-rs migrate` and get
the new columns with defaults; nothing is renamed or removed.

**License.** MIT OR Apache-2.0.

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
instructions, and the release checklist in the README says what pushing a tag
now produces.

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

**Changed.** The release checklist in the README said a version bump is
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
