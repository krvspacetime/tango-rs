use crate::models::youtube::VideoRecord;

pub enum Event {
    HarvestVideo {
        url: String,
        output: String,
    },
    HarvestChannel {
        url: String,
        limit: u64,
        tab: String,
        output: String,
    },
    SaveToDatabase {
        records: Vec<VideoRecord>,
    },
}
