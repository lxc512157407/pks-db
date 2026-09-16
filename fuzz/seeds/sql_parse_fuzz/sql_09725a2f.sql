WITH targets AS (SELECT 10 AS target_a)
DELETE FROM t WHERE a IN (SELECT target_a FROM targets) RETURNING a