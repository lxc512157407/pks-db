COPY test TO '{TEST_DIR}/partitioned6' (FORMAT PARQUET, PARTITION_BY part_col, PER_THREAD_OUTPUT TRUE);
----
Not implemented Error: Can't combine PER_THREAD_OUTPUT and PARTITIONED BY for COPY