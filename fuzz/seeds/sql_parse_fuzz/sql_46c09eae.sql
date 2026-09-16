WITH RECURSIVE t(k, v) USING KEY (k, min(abs(v)) AS v) AS (
	VALUES (1, -5)
	UNION
	SELECT k + 1, -v FROM t WHERE k < 2
)
TABLE t