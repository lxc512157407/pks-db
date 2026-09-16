SELECT i, j, k, x
FROM read_parquet('{DATA_DIR}/parquet-testing/hive-partitioning/union_by_name/*/*.parquet', hive_partitioning=0, union_by_name=1)
ORDER BY j, x NULLS LAST