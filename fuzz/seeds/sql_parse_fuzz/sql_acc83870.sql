WITH per_file AS (
	SELECT
		filename,
		v,
		lag(v) OVER (PARTITION BY filename ORDER BY file_row_number) AS prev_v
	FROM read_parquet(
		'{TEST_DIR}/ordered_partitioned_default_asc/**/*.parquet',
		filename = true,
		file_row_number = true,
		hive_partitioning = true
	)
)
SELECT count(*) FROM per_file WHERE prev_v IS NOT NULL AND prev_v > v