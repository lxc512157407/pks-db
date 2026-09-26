CREATE TABLE expr_prune_prefix_corner AS
	SELECT range::INTEGER AS x,
		CASE
			WHEN range < 2048 THEN NULL
			WHEN range < 4096 THEN 'a' || lpad((range - 2048)::VARCHAR, 4, '0')
			WHEN range < 6144 THEN 'b' || lpad((range - 4096)::VARCHAR, 4, '0')
			ELSE 'c' || lpad((range - 6144)::VARCHAR, 4, '0')
		END AS s,
		CASE WHEN range % 2 = 0 THEN 'a' ELSE 'b' END AS p
	FROM range(8192)