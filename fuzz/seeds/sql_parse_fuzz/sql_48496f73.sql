CREATE VIEW renderer_plan AS
SELECT a.g, count(*) AS c, sum(sum(a.i)) OVER () AS w
FROM renderer_t a JOIN renderer_t b ON a.i = b.i
WHERE a.i > 2 AND b.s <> 'v9'
GROUP BY a.g
ORDER BY a.g
LIMIT 3