COPY (
	SELECT
		i//50 id,
		{'a': i, 'b': 21} s
	FROM range(100) t(i)
) TO '{TEST_DIR}/hive_partitioned_struct_col' (FORMAT PARQUET, PARTITION_BY (id))