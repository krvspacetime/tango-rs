//! Everything tango-rs knows, minus its command line.
//!
//! The workspace has two binaries over one library: `tango-rs` harvests and
//! searches, `tango-api` serves the same database over HTTP. They must agree
//! about the schema, about what a search field means, and about how a query is
//! validated — and a disagreement there is silent, because both answers look
//! like plausible results.
//!
//! So the shared half lives here rather than being written twice. The API used
//! to carry its own copy of the `search_content` call, its own field-list
//! parsing and its own query validation, and every change to the search
//! signature had to be made in both crates at once.
//!
//! Layering, innermost first:
//!
//! - `entities`      SeaORM rows, one per table
//! - `models`        what yt-dlp and the Data API return, and the events
//!                   that drive a harvest
//! - `services`      the backends that fetch, and the database adapter that
//!                   stores
//! - the rest        the pipelines that use both: `app`, `search`,
//!                   `transcript`, `transcript_search`, `migration`
//!
//! A binary is responsible for parsing arguments and for printing. Nothing in
//! here writes to a file, spawns a process, or decides what a flag is called.

pub mod app;
pub mod app_v3;
pub mod cancel;
pub mod categorize;
pub mod config;
pub mod constants;
pub mod doctor;
pub mod duration;
pub mod entities;
pub mod filter;
pub mod migration;
pub mod models;
pub mod search;
pub mod services;
pub mod status;
pub mod transcript;
pub mod transcript_filter;
pub mod transcript_search;
