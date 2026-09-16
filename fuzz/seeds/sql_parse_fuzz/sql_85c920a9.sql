WITH RECURSIVE tbl(key,b) USING KEY (key , bit_or(b)) AS (
	SELECT 1, '0001' :: BIT
	UNION ALL
	SELECT key, b << 1
	FROM tbl
	WHERE b < '1000' :: BIT
) TABLE tbl