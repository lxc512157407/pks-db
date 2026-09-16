SELECT s.page_type, s.encoding, s."count"
FROM (SELECT unnest(encoding_stats) AS s FROM parquet_metadata('{TEST_DIR}/encoding_stats_v2.parquet'))