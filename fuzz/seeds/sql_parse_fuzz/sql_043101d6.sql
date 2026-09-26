SELECT * FROM read_csv_auto ('{TEST_DIR}/csv_file.csv', auto_type_candidates=[]);
----
auto_type_candidates requires at least one type