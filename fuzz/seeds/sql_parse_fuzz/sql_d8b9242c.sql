SELECT *
FROM (VALUES (1, 1)) l(x, a)
LEFT JOIN (VALUES (2, 1)) r(x, b)
ON join_extract({'v': 1}) = 1
AND EXISTS (
	SELECT 1
	WHERE l.a = r.b
)