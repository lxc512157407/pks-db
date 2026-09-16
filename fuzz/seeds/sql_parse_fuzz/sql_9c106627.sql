SELECT * FROM parquet_metadata('{DATA_DIR}/parquet-testing/arrow/lineitem-arrow.parquet')
----
<REGEX>:.*Permission Error: Cannot access file.*