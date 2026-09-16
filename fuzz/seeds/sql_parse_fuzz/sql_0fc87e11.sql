WITH cte AS MATERIALIZED (
	SELECT i, md5(i::VARCHAR) AS digest
	FROM range(100) t(i)
)
SELECT count(*) FROM cte WHERE digest < '4'
UNION ALL
SELECT count(*) FROM cte WHERE digest > 'c'