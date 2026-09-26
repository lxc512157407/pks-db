WITH files AS (
	SELECT p, count(DISTINCT filename) file_count
	FROM read_parquet(
		'{TEST_DIR}/partitioned_rotation_size/**/*.parquet',
		filename = true,
		hive_partitioning = true
	)
	GROUP BY p
)
SELECT min(file_count) > 1
FROM files