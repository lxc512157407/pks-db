SELECT 
	i,
	{func}(i ORDER BY i // 2, i) OVER (
		ORDER BY i // 2
		ROWS BETWEEN 3 PRECEDING AND 3 FOLLOWING 
		EXCLUDE TIES
	) AS f,
FROM range(10) tbl(i)
ORDER BY i;
----
EXCLUDE is not supported for the window function