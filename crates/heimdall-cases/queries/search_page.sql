-- One page of search hits (heimdall-cases, search.rs); the SQL of `heimdall/search/service.py`.
-- $1 the operator's words, $2 limit + 1, $3 offset, $4 the case or NULL for every case,
-- $5..$8 whether entities, notes, evidence and job results are wanted.
WITH q AS (SELECT websearch_to_tsquery('english'::regconfig, $1) || websearch_to_tsquery('simple'::regconfig, $1) AS query),
hits AS (
        SELECT 'entity' AS kind, en.id AS id, en.case_id, en.updated_at AS ts,
            max(ts_rank_cd(st.search_tsv, q.query, 32)) AS rank
        FROM graph.statement st
        JOIN graph.entity en ON en.id = st.entity_id AND en.merged_into IS NULL, q
        WHERE $5::bool AND st.search_tsv @@ q.query
            AND st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
            AND ($4::text IS NULL OR en.case_id = $4)
        GROUP BY en.id, en.case_id, en.updated_at
    UNION ALL
        SELECT 'note' AS kind, n.id AS id, n.case_id, n.updated_at AS ts,
            ts_rank_cd(n.search_tsv, q.query, 32) AS rank
        FROM core.note n, q
        WHERE $6::bool AND n.search_tsv @@ q.query AND ($4::text IS NULL OR n.case_id = $4)
    UNION ALL
        SELECT 'evidence' AS kind, e.sha256 AS id, e.case_id, e.captured_at AS ts,
            ts_rank_cd(e.text_extracted, q.query, 32) AS rank
        FROM evidence.item e, q
        WHERE $7::bool AND e.text_extracted @@ q.query AND e.deleted_at IS NULL
            AND ($4::text IS NULL OR e.case_id = $4)
    UNION ALL
        SELECT 'result' AS kind, r.id AS id, j.case_id, r.created_at AS ts,
            ts_rank_cd(r.search_tsv, q.query, 32) AS rank
        FROM jobs.run_result r
        JOIN jobs.adapter_run ar ON ar.id = r.run_id
        JOIN jobs.job j ON j.id = ar.job_id, q
        WHERE $8::bool AND r.search_tsv @@ q.query AND ($4::text IS NULL OR j.case_id = $4)
    ORDER BY rank DESC, ts DESC, id
    LIMIT $2 OFFSET $3)
SELECT h.kind AS "kind!", h.id AS "id!", h.case_id AS "case_id!", c.title AS "case_title!", h.ts AS "ts!",
    h.rank AS "rank!",
    n.body_md AS "note_body?",
    e.mime AS "mime?", e.original_name AS "original_name?", e.adapter AS "evidence_adapter?",
    e.derived_from_sha256 AS "derived_from_sha256?",
    e.transform ->> 'op' AS "op?",
    r.kind AS "result_kind?", ar.adapter AS "result_adapter?", ar.id AS "run_id?", ar.job_id AS "job_id?",
    en.caption AS "caption?", en.schema AS "entity_schema?",
    ts_headline('english',
        left(CASE h.kind
            WHEN 'entity' THEN (
                SELECT string_agg(DISTINCT st.value, ' · ' ORDER BY st.value) FROM graph.statement st
                WHERE st.entity_id = h.id AND st.search_tsv @@ q.query
                    AND st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted'))
            WHEN 'note' THEN n.body_md
            WHEN 'evidence' THEN e.text_content
            ELSE (SELECT string_agg(v #>> '{}', ' · ') FROM
                jsonb_path_query(r.payload, 'strict $.** ? (@.type() == "string")') v) END, 200000),
        q.query, 'MaxFragments=2, MaxWords=28, MinWords=10, ShortWord=2, FragmentDelimiter=" … ", StartSel=, StopSel=') AS headline
FROM hits h
JOIN core.case c ON c.id = h.case_id
CROSS JOIN q
LEFT JOIN core.note n ON h.kind = 'note' AND n.id = h.id
LEFT JOIN evidence.item e ON h.kind = 'evidence' AND e.sha256 = h.id AND e.case_id = h.case_id
LEFT JOIN jobs.run_result r ON h.kind = 'result' AND r.id = h.id
LEFT JOIN jobs.adapter_run ar ON ar.id = r.run_id
LEFT JOIN graph.entity en ON h.kind = 'entity' AND en.id = h.id
ORDER BY h.rank DESC, h.ts DESC, h.id
