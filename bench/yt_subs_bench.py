"""Benchmark yt-subs against tango-rs's `transcript` command.

Runs the same work on the same videos so the two are comparable:

  * same language request, source policy and match mode
  * same two halves - fetch the caption file, then parse and deduplicate it

What is NOT the same, and matters when reading the numbers:

  tango-rs also writes every cue to PostgreSQL. A 900-cue video is 900 rows,
  against a remote database. yt-subs writes files to disk instead, which is
  nearly free. So this measures the YouTube and parsing cost of each, and the
  database cost has to be accounted for separately - see README notes in
  docs/commands.md#transcript.

Requires the gitignored reference clone:

    cd yt-subs && uv run python ../bench/yt_subs_bench.py ../bench_videos.txt

Generate the video list with the same ordering the transcript command uses
(50 newest for the channel):

    psql "$DATABASE_URL" -t -A -c \\
      "SELECT v.id FROM videos v JOIN channels c ON c.id = v.channel_id
       WHERE c.handle = '@veritasium' ORDER BY v.published_at DESC LIMIT 50;" \\
      > bench_videos.txt

Phases are timed separately because they have very different shapes: one
yt-dlp extraction dominates, while parsing is CPU-bound and near-instant.

Measured 2026-09-28 on 50 Veritasium videos, 15288 cues:

    download  (yt-dlp)     261.6s    5.23s/video
    index     (parse)        2.6s    0.05s/video
    total                   264.2s    5.28s/video

The same 50 through `tango-rs transcript` took 1346s, but that figure is not
comparable: it includes writing 15288 cue rows to a remote PostgreSQL, and a
later instrumented run put the database at 0.89s per video against 0.62s for
the HTTP fetch and nothing measurable for parsing. See the [timing] line the
transcript command now prints.
"""

from __future__ import annotations

import sys
import time
from pathlib import Path

from yt_subs import extensions as ext
from yt_subs.client import YtSubs

# The same request `tango-rs transcript` is given by default.
LANGUAGES = "en"
SOURCE_POLICY = "manual_then_auto"
LANGUAGE_MATCH = "regional"


def main() -> int:
    video_ids = [line.strip() for line in Path(sys.argv[1]).read_text().splitlines() if line.strip()]
    out_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("bench_subs_out")

    client = YtSubs(
        languages=LANGUAGES,
        source_policy=SOURCE_POLICY,
        language_match=LANGUAGE_MATCH,
        subtitle_format="vtt",
        output_dir=out_dir,
    )

    download_total = 0.0
    index_total = 0.0
    cues_total = 0
    ok = 0
    failed = 0
    rows = []

    wall = time.perf_counter()
    for i, video_id in enumerate(video_ids, 1):
        url = f"https://www.youtube.com/watch?v={video_id}"
        t0 = time.perf_counter()
        try:
            result = client.download(url)
        except Exception as exc:  # noqa: BLE001 - benchmarking, not a test
            failed += 1
            print(f"[{i}/{len(video_ids)}] {video_id}: download failed: {type(exc).__name__}")
            continue
        t1 = time.perf_counter()

        try:
            indices = ext.export_transcript_index(result, output_dir=out_dir)
        except Exception as exc:  # noqa: BLE001
            failed += 1
            print(f"[{i}/{len(video_ids)}] {video_id}: index failed: {type(exc).__name__}")
            continue
        t2 = time.perf_counter()

        cues = sum(len(ix.cues) for ix in indices)
        cues_total += cues
        ok += 1
        download_total += t1 - t0
        index_total += t2 - t1
        rows.append((video_id, t1 - t0, t2 - t1, cues))

    total = time.perf_counter() - wall

    print()
    print(f"videos            {len(video_ids)}")
    print(f"succeeded         {ok}")
    print(f"failed            {failed}")
    print(f"cues              {cues_total}")
    print()
    print(f"download  (yt-dlp)  {download_total:8.1f}s  {download_total / max(ok, 1):6.2f}s/video")
    print(f"index     (parse)   {index_total:8.1f}s  {index_total / max(ok, 1):6.2f}s/video")
    print(f"total               {total:8.1f}s  {total / max(len(video_ids), 1):6.2f}s/video")
    print()

    if rows:
        rows.sort(key=lambda r: r[1], reverse=True)
        print("slowest five (download seconds):")
        for video_id, d, ix, c in rows[:5]:
            print(f"  {video_id}  {d:6.2f}s  {ix:5.2f}s index  {c:5d} cues")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
