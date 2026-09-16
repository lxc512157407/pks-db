WITH RECURSIVE t(i, level) AS (
	SELECT i, 0 FROM range(8192) r(i)
	UNION ALL
	SELECT i, level + 1 FROM t WHERE level < 3
)
SELECT count(*), sum(i), sum(level) FROM t