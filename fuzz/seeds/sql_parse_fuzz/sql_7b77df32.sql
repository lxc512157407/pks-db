EXPLAIN WITH RECURSIVE t(k, v) USING KEY (k) AS (
	VALUES (1, 0)
	UNION ALL
	SELECT n.k, r.v + 1
	FROM t n JOIN recurring.t r ON r.k = n.k AND r.v = n.v
	WHERE n.v < 1
)
SELECT * FROM t