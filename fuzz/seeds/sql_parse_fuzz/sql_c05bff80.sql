SELECT a,b,c 
FROM parquet_scan('{TEST_DIR}/listubn[12].parquet', union_by_name=true)
ORDER BY a