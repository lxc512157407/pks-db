SELECT row(a, b) <> ANY (
	SELECT s
	FROM (VALUES (1, row(1, NULL::INT))) rhs(k, s)
	WHERE k = lhs.a
)
FROM (VALUES (1, 1)) lhs(a, b)
----
not yet supported