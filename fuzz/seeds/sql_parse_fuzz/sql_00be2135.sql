SELECT o.x, EXISTS (
	SELECT *
	FROM (VALUES (1, 1)) l(k, a)
	SEMI JOIN (VALUES (1, 1)) r(k, b)
		ON l.k = r.k
	   AND l.a = r.b + o.x
) AS ex
FROM (VALUES (0), (1)) o(x)
ORDER BY o.x