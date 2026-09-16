SELECT a 
FROM parquet_scan('{TEST_DIR}/ubn*.parquet', UNION_BY_NAME=TRUE)
ORDER BY a