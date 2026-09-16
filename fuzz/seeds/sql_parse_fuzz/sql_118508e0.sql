CREATE OR REPLACE TABLE toy_table AS
  SELECT *
  FROM 'https://github.com/duckdb/duckdb-data/releases/download/v1.0/bp_bug.parquet'