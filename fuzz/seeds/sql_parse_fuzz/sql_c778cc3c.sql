COPY (SELECT 1 AS id, 'Alice' AS name) TO '{TEST_DIR}/enc_union_by_name.parquet'
	(FORMAT PARQUET, ENCRYPTION_CONFIG {footer_key: 'key256'})