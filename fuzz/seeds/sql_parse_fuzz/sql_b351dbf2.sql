CREATE TABLE iceberg_table (
  id int,
  data string,
  category string)
WITH (
  'location'=getvariable('location_var'),
  'table_type'='ICEBERG',
  'format'='parquet'
)
----
<REGEX>:.*WITH clause is not supported for tables in a duckdb catalog.*