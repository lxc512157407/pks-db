SELECT l.a, r.b
FROM pair_empty_l l
FULL OUTER JOIN pair_empty_r r ON EXISTS (
	SELECT 1
	FROM pair_empty_s s
	WHERE s.a = l.a
	  AND s.b = r.b
)
ORDER BY ALL