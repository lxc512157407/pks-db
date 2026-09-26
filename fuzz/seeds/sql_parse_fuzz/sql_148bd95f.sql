SELECT * FROM read_duckdb('{TEST_DIR}/read_duckdb_schema.db', schema_name='s3', table_name='my_tbl')
----
schema_name="s3", table_name="my_tbl"