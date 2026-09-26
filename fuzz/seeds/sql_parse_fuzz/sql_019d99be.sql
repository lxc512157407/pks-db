CREATE TABLE null_empty_list AS SELECT * FROM (VALUES
	([1, 2, 3]),
	([4, 5]),
	([6, 7]),
	([NULL]),
	([]),
	([]),
	([]),
	([]),
    ([8, NULL, 10, 11]),
    (NULL)
) tbl(i)