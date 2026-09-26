select * from read_ndjson_objects('{DATA_DIR}/parquet-testing/blob.parquet')
----
Invalid Input Error: Malformed JSON in file "{DATA_DIR}/parquet-testing/blob.parquet"