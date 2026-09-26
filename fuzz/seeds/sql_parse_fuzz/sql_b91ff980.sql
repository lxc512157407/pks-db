COPY test_hive_default_collision_multi TO '{TEST_DIR}/hive-default-collision-multi'
(FORMAT PARQUET, PARTITION_BY (a, b), OVERWRITE)