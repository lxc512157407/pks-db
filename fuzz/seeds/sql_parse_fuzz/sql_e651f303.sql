WITH RECURSIVE tbl (key, iter, name) USING KEY (key, entropy(name) AS name) AS (
	SELECT 1, it, name
	FROM names
	WHERE it = 1
	UNION ALL
	SELECT tbl.key, tbl.iter + 1, n.name
	FROM tbl, names AS n
	WHERE tbl.iter + 1 = n.it)
SELECT name FROM tbl