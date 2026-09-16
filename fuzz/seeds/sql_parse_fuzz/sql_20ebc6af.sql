CREATE TABLE iceberg_table (
  id int,
  data string,
  category string)
WITH (
	location = 's3://amzn-s3-demo-bucket/iceberg-folder',
	table_type = 'ICEBERG',
    format = 'parquet'
);
----
<REGEX>:.*WITH clause is not supported for tables in a duckdb catalog.*