CREATE TABLE struct_nested AS SELECT * FROM (VALUES
	({'a': {'x': 3, 'x1': 22}, 'b': {'y': 27, 'y1': 44}}),
	({'a': {'x': 9, 'x1': 26}, 'b': {'y': 1, 'y1': 999}}),
	({'a': {'x': 17, 'x1': 23}, 'b': {'y': 3, 'y1': 9999}})
) tbl(i)