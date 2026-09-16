EXPLAIN ANALYZE SELECT COUNT(*), MIN(partition), MAX(partition), SUM(i)
FROM '{TEST_DIR}/partition_join_pushdown/**/*.parquet'
WHERE partition=(SELECT MAX(partition) FROM tbl)