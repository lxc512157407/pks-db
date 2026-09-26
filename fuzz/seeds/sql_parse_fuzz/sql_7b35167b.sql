SELECT duckdb_format_sql('select 1', MAP {'bad_key': 'x'})
----
duckdb_format_sql: unknown config key 'bad_key'