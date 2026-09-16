SELECT row_group_id, fully_filtered, strategy
FROM duckdb_logs_parsed('ParquetPrefetch')
WHERE file_path LIKE '%force.parquet'
ORDER BY row_group_id