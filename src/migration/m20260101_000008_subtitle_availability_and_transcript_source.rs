use sea_orm_migration::prelude::*;

/// Makes transcript fetching possible: records which caption tracks a video
/// has, and lets a video carry both a manual and an auto transcript.
///
/// tango-rs has always derived caption availability and always discarded it, so
/// asking which transcripts to fetch meant re-harvesting every video with
/// yt-dlp. `videos.subtitle_availability` stores it. It is nullable because the
/// v3 backend cannot see caption tracks at all, and NULL has to mean *unknown*
/// rather than *none* - a source policy that reads NULL as "no captions" would
/// skip a video that has them.
///
/// The transcript tables are re-keyed on `(video_id, lang, source)`. Under
/// `(video_id, lang)` a video could hold one transcript per language with
/// nothing recording whether it was human-written, so a policy resolving
/// `AUTO_THEN_MANUAL` would have had to either discard the manual track or
/// mislabel the one it stored.
///
/// There is no backfill for availability: it was never persisted, so it exists
/// only in any `--output` snapshots still on disk.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0008_subtitle_availability_and_transcript_source.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Lossy in the same way 0007's reverse is, and guarded for the same
        // reason: a revert cannot restore `source` into the 0007 shape, and
        // dropping a populated `subtitle_availability` would throw away the
        // only record of a video's caption tracks.
        manager
            .get_connection()
            .execute_unprepared(
                r#"
                DO $$
                BEGIN
                    IF EXISTS (SELECT 1 FROM public.video_transcripts)
                       OR EXISTS (SELECT 1 FROM public.video_transcript_documents) THEN
                        RAISE EXCEPTION
                            'refusing to revert 0008: the transcript tables have rows, and the pre-0008 shape cannot store source';
                    END IF;
                END
                $$;

                ALTER TABLE public.videos DROP COLUMN IF EXISTS subtitle_availability;

                DROP TABLE IF EXISTS public.video_transcripts;
                DROP TABLE IF EXISTS public.video_transcript_documents;

                CREATE TABLE public.video_transcript_documents (
                  video_id text NOT NULL,
                  lang text NOT NULL,
                  body text NOT NULL,
                  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, body)) STORED,
                  updated_at timestamp with time zone NOT NULL DEFAULT now(),
                  CONSTRAINT video_transcript_documents_pkey PRIMARY KEY (video_id, lang),
                  CONSTRAINT video_transcript_documents_video_id_fkey
                    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
                );

                CREATE INDEX video_transcript_documents_tsv_idx
                  ON public.video_transcript_documents USING GIN (tsv);

                CREATE TABLE public.video_transcripts (
                  video_id text NOT NULL,
                  lang text NOT NULL,
                  cue_index integer NOT NULL,
                  start_ms integer NOT NULL,
                  end_ms integer NOT NULL,
                  content text NOT NULL,
                  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, content)) STORED,
                  updated_at timestamp with time zone NOT NULL DEFAULT now(),
                  CONSTRAINT video_transcripts_pkey PRIMARY KEY (video_id, lang, cue_index),
                  CONSTRAINT video_transcripts_start_ms_check CHECK (start_ms >= 0),
                  CONSTRAINT video_transcripts_end_ms_check CHECK (end_ms >= start_ms),
                  CONSTRAINT video_transcripts_video_id_fkey
                    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
                );

                CREATE INDEX video_transcripts_tsv_idx
                  ON public.video_transcripts USING GIN (tsv);

                CREATE INDEX video_transcripts_video_lang_start_idx
                  ON public.video_transcripts (video_id, lang, start_ms);
                "#,
            )
            .await?;
        Ok(())
    }
}
