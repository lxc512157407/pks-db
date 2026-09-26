COPY (SELECT empty_struct FROM test_all_types()) TO '{TEST_DIR}/empty_struct.parquet' (FORMAT PARQUET);
----
Empty STRUCT columns are not supported in the Parquet format