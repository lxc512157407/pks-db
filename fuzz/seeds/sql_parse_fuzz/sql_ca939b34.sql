EXPLAIN
SELECT * 
FROM all_null AS a, all_null AS b 
WHERE (a.x BETWEEN b.x AND b.x)