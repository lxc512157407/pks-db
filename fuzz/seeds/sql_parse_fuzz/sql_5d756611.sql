SELECT database_name = current_database() OR database_name = 'temp'
FROM duckdb_sequences()