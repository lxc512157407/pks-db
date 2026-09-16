EXPLAIN ANALYZE
WITH c AS MATERIALIZED (SELECT i FROM range(10000) t(i))
SELECT (SELECT i FROM c ORDER BY i LIMIT 1),
       (SELECT count(*) FROM c JOIN range(10000) r(i) USING (i)),
       (SELECT count(*) FROM c JOIN range(10000) r(i) USING (i))