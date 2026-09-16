SELECT count(*)
FROM read_parquet('{TEST_DIR}/ordered_only_parallel/*.parquet')