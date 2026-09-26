EXPLAIN
SELECT *
FROM tmp AS t1
NATURAL JOIN tmp AS t2
WHERE t1.range * t1.range = 0