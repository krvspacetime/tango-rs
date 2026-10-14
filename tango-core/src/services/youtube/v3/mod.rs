//! YouTube Data API v3 backend.
//!
//! Separate from the yt-dlp backend rather than folded into its trait: the two
//! disagree about shape, not just implementation. See [`backend`] for why.

pub mod backend;
pub mod client;
pub mod error;
pub mod selector;
pub mod thumbnails;

pub use backend::YoutubeV3;
pub use client::YoutubeV3Client;
