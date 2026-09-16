SELECT l.a, l2.c, r.b
FROM pair_multi_l l
JOIN pair_multi_l2 l2 ON true
FULL OUTER JOIN pair_multi_r r ON EXISTS (
	SELECT 1
	FROM pair_multi_s s
	WHERE s.a = l.a
	  AND s.b = r.b
	  AND s.c = l2.c
)
ORDER BY ALL