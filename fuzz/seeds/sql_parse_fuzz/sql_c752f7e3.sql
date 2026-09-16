SELECT count(*)
FROM read_parquet('{TEST_DIR}/hive_override_u/part=42/*.parquet') u
JOIN read_parquet('{TEST_DIR}/hive_override_s/part=42/*.parquet') s ON u.part = s.part