SELECT count(*) > 1
FROM glob('{TEST_DIR}/ordered_only_asc/*.parquet')