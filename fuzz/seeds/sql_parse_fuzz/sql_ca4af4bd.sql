SELECT count(*) = count(DISTINCT file)
FROM glob('{TEST_DIR}/partitioned_rotation_size/**/*.parquet')