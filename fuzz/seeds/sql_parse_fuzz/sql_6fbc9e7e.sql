SELECT COUNT(*), COUNT(max_i) IS NOT NULL FROM (
SELECT * FROM integers FULL OUTER JOIN (SELECT MAX(i) AS max_i FROM integers) ON i=max_i
)