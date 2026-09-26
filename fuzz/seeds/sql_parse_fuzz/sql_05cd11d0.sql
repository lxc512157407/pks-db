WITH RECURSIVE t(x) AS
(
  SELECT 1
    UNION ALL
  SELECT x+1
  FROM   t
  WHERE  x < 4
),
u(x) AS
(
  SELECT *
  FROM   t
    UNION ALL
  SELECT u.x * 2 + t.x
  FROM   u, t
  WHERE  u.x < 32
)
SELECT *
FROM   u
ORDER BY x
LIMIT 5