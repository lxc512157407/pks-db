CREATE TABLE iceberg_table
SORTED BY (date)
WITH (
  location='s3://amzn-s3-demo-bucket/iceberg-folder',
  table_type='ICEBERG',
  format='parquet'
)
as select range i, range::DATE date from range(10);
----
<REGEX>:.*SORTED BY is not supported for tables in a duckdb catalog.*