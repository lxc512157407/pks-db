SELECT k, a, b,
	list_sort(ARRAY(
		SELECT DISTINCT ax
			FROM UNNEST(a) ta(ax)
			WHERE ax = any(b)
			ORDER BY ALL
	)) ab_intersect
	FROM tbl
	ORDER BY k