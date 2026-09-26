SELECT info['source'] FROM duckdb_logs_parsed('AdaptiveFilter')
WHERE event = 'INIT' AND file_path LIKE '%ord_cab.parquet' ORDER BY timestamp LIMIT 1