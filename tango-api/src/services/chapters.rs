use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::chapters::{Chapter, ChapterList};
use crate::services::ServiceContext;

/// Default page size for the chapters endpoint. Larger than the 24 used by the
/// list endpoints: a video's chapter list is short and a caller almost always
/// wants it whole, so paging is a safety valve rather than the normal shape.
pub const DEFAULT_CHAPTERS_PAGE_SIZE: u32 = 200;

/// Ceiling on `page_size`. A response of 500 chapters is already unusual; the
/// cap keeps a caller from asking for an unbounded list through the query
/// string.
pub const MAX_CHAPTERS_PAGE_SIZE: u32 = 500;

pub struct ChaptersService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> ChaptersService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    /// Everything stored for one video, or `None` when the video does not exist.
    ///
    /// This is the unpaged entry point, kept for callers that already use it.
    /// The list still carries the pagination fields, set so they describe the
    /// whole result: `page = 1`, `page_size = total`, and `pages = 1` when
    /// there is at least one chapter. Prefer [`Self::for_video_page`] for an
    /// HTTP response.
    ///
    /// The video row is read first so the two cases a caller must tell apart -
    /// "no such video" and "this video has no stored chapters" - are not
    /// collapsed into the same empty response. `status` carries the same
    /// distinction for a video that exists: `pending` means never checked,
    /// `no_chapters` means checked and genuinely empty.
    pub async fn for_video(&self, video_id: &str) -> Result<Option<ChapterList>, ApiError> {
        self.load(video_id, None).await
    }

    /// One page of what is stored for one video, or `None` when the video does
    /// not exist.
    ///
    /// `page` is one-based; zero is treated as one. `page_size` is clamped to
    /// `1..=MAX_CHAPTERS_PAGE_SIZE`. The same distinction between a missing
    /// video, an unchecked one (`pending`), and an empty list applies here.
    pub async fn for_video_page(
        &self,
        video_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<Option<ChapterList>, ApiError> {
        self.load(video_id, Some((page, page_size))).await
    }

    async fn load(
        &self,
        video_id: &str,
        paging: Option<(u32, u32)>,
    ) -> Result<Option<ChapterList>, ApiError> {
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

        let total: i64 = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT count(*) AS n FROM public.video_chapters WHERE video_id = $1",
                [video_id.clone().into()],
            ))
            .await?
            .and_then(|row| row.try_get::<i64>("", "n").ok())
            .unwrap_or(0);

        let (page, page_size) = match paging {
            Some((page, page_size)) => (page.max(1), page_size.clamp(1, MAX_CHAPTERS_PAGE_SIZE)),
            // The unpaged call asks for everything in one page. `total` is the
            // row count, so this cannot truncate; zero is clamped to one so the
            // LIMIT stays valid (the result is empty either way).
            None => (1, u32::try_from(total).unwrap_or(u32::MAX).max(1)),
        };

        let offset = (page.saturating_sub(1)) as i64 * i64::from(page_size);
        let rows = self
            .ctx
            .db
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT chapter_index, start_ms, end_ms, title \
                 FROM public.video_chapters WHERE video_id = $1 \
                 ORDER BY chapter_index LIMIT $2 OFFSET $3",
                [
                    video_id.clone().into(),
                    i64::from(page_size).into(),
                    offset.into(),
                ],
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
            total,
            page,
            page_size,
            pages: page_count(total, page_size),
            count: chapters.len() as i64,
            chapters,
        }))
    }
}

/// Number of pages at `page_size`; `0` for an empty list, so a caller can tell
/// "no chapters" from "one empty page".
fn page_count(total: i64, page_size: u32) -> u32 {
    if total == 0 {
        0
    } else {
        ((total + i64::from(page_size) - 1) / i64::from(page_size)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::page_count;

    #[test]
    fn an_empty_list_has_no_pages() {
        assert_eq!(page_count(0, 200), 0);
    }

    #[test]
    fn a_partial_page_rounds_up() {
        assert_eq!(page_count(1, 200), 1);
        assert_eq!(page_count(200, 200), 1);
        assert_eq!(page_count(201, 200), 2);
    }
}
