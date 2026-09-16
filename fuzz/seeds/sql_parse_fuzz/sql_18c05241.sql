FROM read_csv('{DATA_DIR}/csv/afl/20250226_csv_fuzz_error/case_1.csv', force_not_null=012%0, columns={'a':'JSON'});
----