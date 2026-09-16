PREPARE statement as COPY (
	SELECT
		42 AS number,
		true AS is_even
) TO '{TEST_DIR}/prepared_parquet_copy.parquet' (
	FORMAT parquet,
	KV_METADATA {
		number: $1,
	}
)