SELECT q.a, q.b, q.rn, x.v
FROM (
	SELECT l.a, r.b, row_number() OVER (ORDER BY l.a NULLS LAST, r.b NULLS LAST) AS rn
	FROM (VALUES (1), (2)) l(a)
	FULL OUTER JOIN (VALUES (10), (20)) r(b)
	  ON EXISTS (SELECT 1 WHERE l.a = 1 AND r.b = 10)
) q
LEFT JOIN LATERAL (SELECT q.rn + coalesce(q.a, q.b) AS v) x ON true
ORDER BY q.rn