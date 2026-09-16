SELECT column_name, column_type
FROM (DESCRIBE SELECT * FROM read_parquet(['{TEST_DIR}/allow_empty_hive/partition_key=missing/*.parquet'], hive_partitioning = true, allow_empty = true))