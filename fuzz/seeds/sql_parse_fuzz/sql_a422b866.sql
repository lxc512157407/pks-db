COPY (SELECT {'a': 1, 'b': 2}::STRUCT(a INT, b INT) AS s, 1 AS id)
TO '{TEST_DIR}/struct.parquet' (FORMAT PARQUET)