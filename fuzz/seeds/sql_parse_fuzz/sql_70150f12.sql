INSERT INTO test (a, b)
SELECT
	x AS a,
	CASE x % 5
		WHEN 0 THEN 'aaaa'
		WHEN 1 THEN 'bbbb'
		WHEN 2 THEN 'cccc'
		WHEN 3 THEN 'dddd'
		WHEN 4 THEN NULL
	END AS b
FROM range(10_000) t(x)