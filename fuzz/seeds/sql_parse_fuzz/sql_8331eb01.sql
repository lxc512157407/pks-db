EXPLAIN ANALYZE
SELECT sum(payload)
FROM read_parquet('{TEST_DIR}/bloom_interval_nested.parquet')
WHERE iv_struct.iv = INTERVAL '101 days'