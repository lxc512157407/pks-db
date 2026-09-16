SELECT duckdb_format_sql('select a,b,c from t where x=1 and y=2 group by a,b order by a desc limit 10') = $$SELECT a, b, c
FROM t
WHERE x = 1 AND y = 2
GROUP BY a, b
ORDER BY a DESC
LIMIT 10$$