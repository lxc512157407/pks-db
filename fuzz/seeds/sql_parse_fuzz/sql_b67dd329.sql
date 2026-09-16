WITH files AS (
	SELECT p, count(DISTINCT filename) AS file_count
	FROM read_parquet(
		'{TEST_DIR}/delayed_open_file_pressure/**/*.parquet',
		filename = true,
		hive_partitioning = true
	)
	GROUP BY p
)
SELECT max(file_count)
FROM files