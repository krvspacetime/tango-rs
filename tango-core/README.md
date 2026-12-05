# tango-core

The stable platform behind [tango-rs](https://github.com/krvspacetime/tango-rs):
the PostgreSQL schema, SeaORM entities, embedded migrations, configuration, and
the search contract shared by the CLI and the HTTP API.

Use this crate when a project reads a tango database directly, runs the
migrations itself, or needs to agree with the API on what a search field or a
query means.

```toml
[dependencies]
tango-core = "0.3"
```

Documentation:

- [The SQL function contract](https://github.com/krvspacetime/tango-rs/blob/main/docs/rpc.md)
- [Using tango-rs in another project](https://github.com/krvspacetime/tango-rs#using-tango-rs-in-another-project)
- [The migrations](https://github.com/krvspacetime/tango-rs/tree/main/tango-core/src/migration)

Licensed under MIT OR Apache-2.0.
