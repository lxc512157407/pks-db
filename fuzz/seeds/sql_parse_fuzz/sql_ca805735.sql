SELECT count(*)
FROM read_parquet('{TEST_DIR}/bloom_interval_equivalent.parquet')
WHERE iv = INTERVAL '1 day'