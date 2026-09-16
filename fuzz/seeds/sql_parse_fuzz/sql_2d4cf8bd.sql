EXPLAIN WITH RECURSIVE t(k, total) USING KEY (k, sum(total)) AS (
	SELECT i, 1 FROM range(100) r(i)
	UNION
	SELECT n.k, r.total * 0 + 1
	FROM t n JOIN recurring.t r USING (k)
	WHERE n.total < 3
)
TABLE t