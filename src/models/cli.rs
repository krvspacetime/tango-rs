pub enum Mode {
    Video {
        url: String,
        output_path: String,
    },
    Channel {
        url: String,
        limit: u64,
        output_path: String,
    },
}
