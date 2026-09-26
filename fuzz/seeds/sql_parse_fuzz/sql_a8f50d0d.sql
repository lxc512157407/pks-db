COPY (SELECT 42) TO '{TEMP_DIR}/name.duckdb_extension.info' (FORMAT CSV);
----
reserved for DuckDB extensions