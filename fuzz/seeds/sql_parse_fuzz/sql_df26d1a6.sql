CREATE TABLE e(
	i ROW(
		a INT,
		b INT,
		c INT
	) DEFAULT (
		{
			'a': 7
		}
	)
)