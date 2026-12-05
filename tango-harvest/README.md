# tango-harvest

The harvesting pipelines behind [tango-rs](https://github.com/krvspacetime/tango-rs):
the yt-dlp and YouTube Data API backends, normalization, transcripts, chapters,
and the doctor checks, all over the [tango-core](https://crates.io/crates/tango-core)
schema.

Most projects should run the `tango-rs` binary instead of calling this crate
in-process. Depend on it when a harvest belongs inside a service that already
owns the database connection and the run lifecycle.

```toml
[dependencies]
tango-harvest = "0.3"
```

Documentation:

- [Commands and flags](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md)
- [Setup](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md)
- [Using tango-rs in another project](https://github.com/krvspacetime/tango-rs#using-tango-rs-in-another-project)

Licensed under MIT OR Apache-2.0.
