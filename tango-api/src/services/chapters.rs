use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::chapters::{Chapter, ChapterList};
use crate::services::ServiceContext;

pub struct ChaptersService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> ChaptersService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    /// Everything stored for one video, or `None` when the video does not exist.
    ///
    /// The video row is read first so the two cases a caller must tell apart -
    /// "no such video" and "this video has no stored chapters" - are not
    /// collapsed into the same empty response. `status` carries the same
    /// distinction for a video that exists: `pending` means never checked,
    /// `no_chapters` means checked and genuinely empty.
    pub async fn for_video(&self, video_id: &str) -> Result<Option<ChapterList>, ApiError> {
        let video = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT v.id, v.title, v.chapters_status \
                 FROM public.videos v WHERE v.id = $1",
                [video_id.to_string().into()],
            ))
            .await?;

        let Some(video) = video else { return Ok(None) };

        let video_id: String = video.try_get("", "id")?;
        let video_title: String = video.try_get("", "title")?;
        let status: String = video.try_get("", "chapters_status")?;

        let rows = self
            .ctx
            .db
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT chapter_index, start_ms, end_ms, title \
                 FROM public.video_chapters WHERE video_id = $1 \
                 ORDER BY chapter_index",
                [video_id.clone().into()],
            ))
            .await?;

        let chapters = rows
            .iter()
            .map(|row| {
                let start_ms: i32 = row.try_get("", "start_ms")?;
                Ok(Chapter {
                    index: row.try_get("", "chapter_index")?,
                    start_ms,
                    end_ms: row.try_get("", "end_ms")?,
                    start_seconds: start_ms / 1000,
                    title: row.try_get("", "title")?,
                    url: format!(
                        "https://www.youtube.com/watch?v={video_id}&t={}s",
                        start_ms / 1000
                    ),
                })
            })
            .collect::<Result<Vec<_>, sea_orm::DbErr>>()?;

        Ok(Some(ChapterList {
            video_id,
            video_title,
            status,
            count: chapters.len() as i64,
            chapters,
        }))
    }
}
