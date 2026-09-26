SELECT count(*)
FROM read_parquet('{TEST_DIR}/timestamp_ms_infinity.parquet')
WHERE ts IN ('-infinity'::TIMESTAMP_MS, 'infinity'::TIMESTAMP_MS)