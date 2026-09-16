WITH RECURSIVE tbl(a,b,c) USING KEY (a, c , list(b), max(c)) AS (
	SELECT 1, 1, NULL
	UNION ALL
    SELECT tbl.a, tbl.b - 1, a.b
	FROM tbl, recurring.tbl AS a
	WHERE tbl.b > 0)
SELECT * FROM tbl;
----
<REGEX>:.*cannot be used as both key and aggregate.*