WITH t1 AS (
FROM (VALUES (1,2),(2,4)) t1(id, value)
),
t2 AS (
FROM (VALUES (1,3)) t2(id, value)
)
FROM t1 
ASOF LEFT JOIN t2 
	ON t1.id <= t2.id
ORDER BY 1