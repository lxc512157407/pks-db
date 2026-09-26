WITH RECURSIVE tbl(key,b) USING KEY (key, bit_and(b)) AS (
	SELECT 1, '1111' :: BIT
	UNION ALL
	SELECT key, b << 1
	FROM tbl
	WHERE b > '0000' :: BIT
) TABLE tbl