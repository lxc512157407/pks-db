WITH RECURSIVE tbl(a, b) USING KEY (a , max(b)) AS (
	SELECT 1, 5
	UNION ALL
	SELECT a, b - 1
	FROM tbl
	WHERE b > 0)
TABLE tbl