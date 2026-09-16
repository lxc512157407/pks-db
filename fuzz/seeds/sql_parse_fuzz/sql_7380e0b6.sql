WITH RECURSIVE t(k, v) USING KEY (k) AS (
	SELECT i, 0 FROM range(8192) r(i)
	UNION ALL
	SELECT n.k, r.v + 1
	FROM t n JOIN recurring.t r USING (k)
	WHERE n.v < 3
)
SELECT count(*), min(v), max(v), sum(v) FROM t