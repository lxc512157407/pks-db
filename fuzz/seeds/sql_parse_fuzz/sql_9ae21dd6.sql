SELECT list_transform([[1], [4], NULL, [1], [8]], lambda x: list_concat(
	list_transform(x, lambda y: CASE WHEN y > 1 THEN 'yay' ELSE 'nay' END), x::VARCHAR[]))