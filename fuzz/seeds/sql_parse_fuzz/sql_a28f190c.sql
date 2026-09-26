SELECT count(*), count(DISTINCT p)
FROM read_parquet('{TEST_DIR}/delayed_open_file_pressure/**/*.parquet', hive_partitioning = true)