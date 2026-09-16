SELECT g,
	mode(v ORDER BY ord) FILTER (WHERE keep),
	mode(ord) FILTER (WHERE false)
FROM mode_rewrite
GROUP BY g
ORDER BY g