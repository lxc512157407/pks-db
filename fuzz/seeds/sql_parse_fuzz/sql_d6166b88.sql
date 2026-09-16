WITH two AS (
	SELECT total_uncompressed_size AS sz
	FROM parquet_metadata('{TEST_DIR}/dict-two-values-v2.parquet')
), three AS (
	SELECT total_uncompressed_size AS sz
	FROM parquet_metadata('{TEST_DIR}/dict-three-values-v2.parquet')
)
SELECT CASE WHEN two.sz * 3 < three.sz * 2 THEN 1 ELSE 0 END
FROM two, three