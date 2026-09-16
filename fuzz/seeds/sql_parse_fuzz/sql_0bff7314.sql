WITH RECURSIVE t(k, v) USING KEY (k) AS (
	SELECT i, 0 FROM range(2049) r(i)
	UNION ALL
	SELECT k, v + 1 FROM t WHERE v < 0
)
SELECT count(*), min(k), max(k) FROM t