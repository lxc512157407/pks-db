SELECT duckdb_format_sql('select a, b, c from long_table_name', MAP {'inline_threshold': '10'}) = $$SELECT
    a,
    b,
    c
FROM long_table_name$$