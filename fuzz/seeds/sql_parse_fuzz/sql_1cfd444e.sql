SELECT sum(a + b + c + g)
FROM read_parquet('{TEST_DIR}/rgo.parquet')
WHERE g = 500