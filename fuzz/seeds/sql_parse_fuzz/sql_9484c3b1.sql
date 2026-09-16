EXPLAIN SELECT id, gp, v FROM (SELECT id, g + 1 AS gp, s, v FROM t)
QUALIFY row_number() OVER (PARTITION BY gp ORDER BY s) = 1