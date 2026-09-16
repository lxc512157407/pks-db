CREATE OR REPLACE TABLE t AS SELECT
	range::INTEGER AS int_col,
	md5(range::VARCHAR)::VARCHAR AS varchar_col
FROM range(200)