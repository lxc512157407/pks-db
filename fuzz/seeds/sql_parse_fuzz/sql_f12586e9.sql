COPY (
	SELECT
		*
	FROM
		test
) TO '{TEST_DIR}/partition_by_test.parquet' (
	FORMAT PARQUET,
	PARTITION_BY user
)