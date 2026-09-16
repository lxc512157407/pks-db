COPY (
	SELECT i AS id,
		CASE
			WHEN i >= 59392 AND i < 112640 THEN NULL
			ELSE {a: 'hello', b: 42.0}
		END::STRUCT(a VARCHAR, b DOUBLE) AS col
	FROM range(122880) t(i)
) TO '{TEST_DIR}/skip_null_struct.parquet' (FORMAT PARQUET, ROW_GROUP_SIZE 122880)