SELECT typeof(first(column0)), typeof(first(column1)), COUNT(*), SUM(column0), MAX(len(column1)) FROM read_csv_auto(
    '{DATA_DIR}/csv/error/mismatch/big_bad*.csv',
    sample_size=1,
    rejects_scan = 'rejects_scan_3',
     rejects_table = 'rejects_errors_3'
    )