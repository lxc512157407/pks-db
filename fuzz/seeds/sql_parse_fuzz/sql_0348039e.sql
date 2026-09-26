SELECT
	t3.id,
	b.c2 AS m1,
	b.c2 AS m2
FROM t3
CROSS JOIN (SELECT 42 AS x) t2
LEFT JOIN t a ON t3.id = a.id
LEFT JOIN t b ON t3.id = b.id
LEFT JOIN t c ON t3.id = c.id