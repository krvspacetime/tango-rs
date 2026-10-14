pub const DEFAULT_YTDLP: &str = "yt-dlp.exe";
pub const DEFAULT_DB_HOST: &str = "localhost";

/// Where harvest snapshots are written when `--output` names a bare file.
///
/// The database is the store; a snapshot is opt-in. Keeping them in one
/// directory means a harvest cannot scatter files across the repository root.
pub const DEFAULT_OUTPUT_DIR: &str = "out";
