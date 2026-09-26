create table union_tbl(
	col UNION(
		a BOOL,
		b INTEGER,
		c TINYINT
	)
)