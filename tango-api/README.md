# tango-api

A read-only HTTP view of the database `tango-rs` writes.

No hosted Postgres, no second set of credentials: whatever the CLI harvested
with, this serves. Both read the same `.env`, and both walk up from the working
directory to find it, so `cargo run` from this directory and `cargo run` from the
repository root reach the same database.

```powershell
cargo run                       # serve on 127.0.0.1:3000
cargo run -- migrate            # apply pending schema migrations
cargo run -- migrate --status   # list every migration and which are applied
```

`migrate` is here rather than only in the harvester because the API reads a
database it does not create. Serving a corpus harvested elsewhere is a reasonable
thing to want, and it should not require installing the thing that wrote it.

**The API reference lives in
[docs/api.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/api.md).**
Endpoints, query parameters, response shapes and the semantics that are easy to
get wrong.

## What is shared with the harvester, and what is not

`tango-api` depends on `tango-core`, the stable schema/search crate, for the
three things every consumer must agree about:

- the **schema** — the migrations, and the `search_content` signature they
  define;
- **what a search field means** — the `in=` list, its aliases, and the rule that
  an unknown field is a 400;
- **what a query may be** — the length bounds and the character filter.

What stays here is transport: a pager, an HTTP status code, and the `url` a
browser can open. The search call, the field parsing, the query validation and
the count were all duplicated in this crate at one point, which meant a change to
a search signature had to be made in both places at once and a disagreement
between them would have been silent — both answers look like plausible results.

## Layout

```
src/
  main.rs         routing, timeouts, graceful shutdown, `migrate`
  config.rs       the shared `.env`/profile walk, plus HOST and PORT
  db.rs           one shared pool, bounded connect timeouts
  errors.rs       400 / 404 / 500, with database detail logged not returned
  models/         response shapes and the columns behind them
  services/       the queries
  routes/         HTTP surface only
```

Every model reads its own row with a `from_row` and a matching `COLUMNS` const.
That is deliberately not a derive: adding a column to the SELECT without adding
it to the struct is a runtime error rather than a compile error, which is the
failure mode this project keeps meeting. Every value is bound — the only string
interpolated into SQL is a sort column, and that comes from a closed enum.
