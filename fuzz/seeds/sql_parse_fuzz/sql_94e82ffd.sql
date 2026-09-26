UPDATE table3
SET c3 = t2.c2
FROM table2 AS t2
RETURNING a3, b3, c3 IN (1, 2, 3, 100, 200)