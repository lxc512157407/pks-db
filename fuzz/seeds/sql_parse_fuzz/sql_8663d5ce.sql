SELECT l.x, a.x
FROM (VALUES (1)) l(x)
LEFT JOIN ((VALUES (1)) a(x) JOIN (VALUES (1)) b(x) USING (x))
ON EXISTS (
	SELECT 1
	WHERE l.x = x
)