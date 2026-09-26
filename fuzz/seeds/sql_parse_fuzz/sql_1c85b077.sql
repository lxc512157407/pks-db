SELECT typeof(first(column0)), typeof(first(column1)), COUNT(*), SUM(column0), MAX(len(column1)) FROM read_csv_auto(
    '{DATA_DIR}/csv/error/mismatch/big_bad*.csv',
    sample_size=1,
     rejects_table = 'rejects_errors_3',
     store_rejects = false
    );
----
REJECTS_TABLE option is only supported when store_rejects is not manually set to false