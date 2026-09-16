CREATE TABLE iceberg_table
WITH (
  'location',
  'table_type',
  'format'
)
as select range id, range::DATE date from range(10);
----
<REGEX>:.*WITH clause is not supported for tables in a duckdb catalog.*