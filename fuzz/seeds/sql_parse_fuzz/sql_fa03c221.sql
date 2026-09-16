CREATE TABLE list_of_lists_simple AS SELECT * FROM (VALUES
	([[1, 2, 3], [4, 5]]),
	([[6, 7]]),
	([[8, 9, 10], [11, 12]])
) tbl(i)