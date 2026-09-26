SELECT count(DISTINCT accepted_column_gap) > 1
FROM duckdb_logs_parsed('ParquetPrefetch')
WHERE file_path LIKE '%train-services%'