SELECT i, column_name, min, max
FROM range(2) t(i),
LATERAL (
	SUMMARIZE SELECT i + j AS x FROM range(2) u(j)
)
ORDER BY i