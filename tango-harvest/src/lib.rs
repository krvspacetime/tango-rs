//! The harvester: everything that fetches from YouTube and writes the corpus.
//!
//! This crate depends on `tango-core` for the schema, the entities, the
//! migrations and the search contract. The dependency is deliberately one-way:
//! the API and a downstream project can depend on `tango-core` without compiling
//! a single line of this crate.
//!
//! Layering, innermost first:
//!
//! - `models`     what yt-dlp and the Data API return, and the events that
//!                drive a harvest
//! - `services`   the backends that fetch, and the database adapter that stores
//! - the rest     the pipelines that use both: `app`, `app_v3`, `transcript`,
//!                `categorize`, `doctor`, `status`
//!
//! A binary is responsible for parsing arguments and for printing. Nothing in
//! here decides what a flag is called.

pub mod app;
pub mod app_v3;
pub mod cancel;
pub mod categorize;
pub mod chapters;
pub mod config;
pub mod constants;
pub mod doctor;
pub mod duration;
pub mod filter;
pub mod models;
pub mod services;
pub mod status;
pub mod transcript;
pub mod transcript_filter;

/// Conversions from source-shaped records to SeaORM active models.
///
/// These live here rather than in `tango-core` because they are the join
/// between a yt-dlp payload and the schema. The entity crate stays a pure
/// description of the tables; the harvester owns the mapping into them.
mod conversions;
