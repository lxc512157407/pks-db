EXPLAIN ANALYZE
SELECT count(*)
FROM read_parquet('{TEST_DIR}/bloom_in.parquet')
WHERE r IN (100, 103)