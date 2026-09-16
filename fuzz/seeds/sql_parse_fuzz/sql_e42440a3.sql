SELECT BOOL_AND(NOT bloom_filter_excludes)
FROM parquet_bloom_probe('{TEST_DIR}/bloom_interval_equivalent.parquet', 'iv', INTERVAL '101 days')