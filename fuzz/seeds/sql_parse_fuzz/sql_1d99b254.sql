INSERT INTO tbl (a)
SELECT CASE
	WHEN (i % 7) = 0 THEN NULL
	ELSE getvariable('my_string') || i
END
FROM range(5000) t(i)