SELECT column_id, BOOL_AND(bloom_filter_offset > 4), BOOL_AND(bloom_filter_length > 1)
FROM parquet_metadata('{TEST_DIR}/bloom_decimal.parquet')
WHERE column_id IN (0, 1)
GROUP BY column_id
ORDER BY column_id