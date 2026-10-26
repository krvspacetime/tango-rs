-- The project's own table.
--
-- tango-rs never reads or writes this table. It only references a tango-owned
-- table by foreign key, which is allowed and expected: the corpus is the
-- project's to annotate. Keeping the annotation in a side table rather than a
-- new column on `videos` is what makes it survive every tango upgrade - tango
-- cannot rename a table it does not know exists.
--
-- Applied by the project's own `migrate` command, which is separate from
-- `tango-rs migrate`. The two ledgers are independent: tango owns
-- `seaql_migrations`, and this file is recorded in `project_migrations`.
--
-- One statement per file, deliberately: `migrate` sends each file as a single
-- command. A second change is a new `0002_...` file with an entry in
-- `MIGRATIONS`, not an edit here - this file has run somewhere already, and its
-- content is never read again. Never edit a tango table here.

CREATE TABLE IF NOT EXISTS project_notes (
  video_id   text PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
  note       text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);
