WITH RECURSIVE t(k, v) USING KEY (k) AS (
	VALUES (NULL::INTEGER, 0), (1, 0)
	UNION ALL
	SELECT n.k, r.v + 1
	FROM t n JOIN recurring.t r ON r.k = n.k
	WHERE n.v < 1
)
SELECT k, v FROM t