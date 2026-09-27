-- Hands-on test queries for the search function.
--
-- Everything here is read-only. Run against the database configured in .env:
--
--   psql "$(grep -E '^DB_URL=' .env | cut -d= -f2- | tr -d '\r\n\"')" -f bench/search-queries.sql
--
-- The two interesting behaviours are the tier ordering and the fuzzy noise
-- floor; both are shown below.

\echo '== 0. what is searchable right now =='
SELECT 'videos' AS source, count(*) FROM videos
UNION ALL
SELECT 'playlists', count(*) FROM playlists;

\echo ''
\echo '== 1. plain full-text: "spider" =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('spider')
LIMIT 5;

\echo ''
\echo '== 2. multi-word full-text, both tiers at once =='
-- The point of the tiers: the fts hit sorts first even where a fuzzy score
-- is numerically higher.
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('spider web')
LIMIT 6;

\echo ''
\echo '== 3. a typo: "spder man" -> no fts match, the fuzzy tier carries it =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('spder man')
LIMIT 5;

\echo ''
\echo '== 4. the noise floor: a nonsense query still returns rows =='
-- "zzzznotathing" scores ~0.36 against unrelated titles, against ~0.40 for
-- the real typo above. No threshold separates them.
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('zzzznotathing')
LIMIT 5;

\echo ''
\echo '== 5. the same nonsense query, full-text only: empty =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('zzzznotathing', include_fuzzy := false)
LIMIT 5;

\echo ''
\echo '== 6. scoped to one channel =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('spider', p_channel_id := 'UCHnyfMqiRRG1u-2MsSQLbXA')
LIMIT 5;

\echo ''
\echo '== 7. literal substring, skipping full-text entirely =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('Spider', exact_only := true)
LIMIT 5;

\echo ''
\echo '== 8. quoted phrase and negation =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('"spider web"')
LIMIT 3;

SELECT matched_by, round(score::numeric, 3) AS score, left(title, 50) AS title
FROM search_content('spider -silk')
LIMIT 3;

\echo ''
\echo '== 9. pagination =='
SELECT matched_by, round(score::numeric, 3) AS score, left(title, 46) AS title
FROM search_content('spider', page_num := 2, page_size := 2)
LIMIT 5;

\echo ''
\echo '== 10. why the tiers exist: the two scores are not comparable =='
-- ts_rank sits far below the similarity floor, so ordering both on one
-- column puts fuzzy hits first.
SELECT 'fts' AS tier, count(*), round(min(score)::numeric, 3) AS min,
       round(avg(score)::numeric, 3) AS avg, round(max(score)::numeric, 3) AS max
FROM search_content('spider web', include_fuzzy := false)
UNION ALL
SELECT 'fuzzy', count(*), round(min(score)::numeric, 3), round(avg(score)::numeric, 3),
       round(max(score)::numeric, 3)
FROM search_content('spider web', include_fuzzy := true)
WHERE matched_by = 'fuzzy';

\echo ''
\echo '== 11. the search reads the generated fts column, not a LIKE =='
EXPLAIN (COSTS OFF)
SELECT id FROM videos WHERE fts @@ websearch_to_tsquery('english', 'spider');

\echo ''
\echo '== 12. the indexes in play =='
SELECT indexname, indexdef
FROM pg_indexes
WHERE tablename IN ('videos', 'playlists')
  AND (indexdef LIKE '%fts%' OR indexdef LIKE '%trgm%')
ORDER BY tablename, indexname;
