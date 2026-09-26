SELECT o.x, EXISTS (
  SELECT *
  FROM (VALUES (1)) l(a)
  SEMI JOIN (VALUES (2)) r(b)
    ON l.a = 1 AND o.x = 10
) AS ex
FROM (VALUES (10), (20)) o(x)
ORDER BY o.x