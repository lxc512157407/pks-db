SELECT l.a, l.x, r.b, r.y
FROM pair_l l
FULL OUTER JOIN pair_r r ON EXISTS (
	SELECT 1 FROM pair_s s WHERE s.a = l.a AND s.b = r.b
) OR l.x * 10 = r.y
ORDER BY ALL