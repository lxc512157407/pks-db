COPY (
	SELECT CASE
		WHEN range < 2048 THEN 'A' || lpad(range::VARCHAR, 4, '0')
		WHEN range < 4096 THEN 'İ' || lpad((range - 2048)::VARCHAR, 4, '0')
		WHEN range < 6144 THEN 'K' || lpad((range - 4096)::VARCHAR, 4, '0')
		WHEN range < 8192 THEN 'z' || lpad((range - 6144)::VARCHAR, 4, '0')
		ELSE 'Å' || lpad((range - 8192)::VARCHAR, 4, '0')
	END AS s
	FROM range(10240)
) TO '{TEST_DIR}/expr_prune_ilike_unicode_bounds.parquet' (FORMAT PARQUET, ROW_GROUP_SIZE 2048)