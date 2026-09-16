WITH d(v, ord) AS (
	VALUES ('a', NULL), ('a', 4), ('b', 3), ('b', 5)
)
SELECT mode(v ORDER BY ord ASC NULLS LAST),
	mode(v ORDER BY ord DESC NULLS FIRST),
	mode(v ORDER BY ord DESC NULLS LAST)
FROM d