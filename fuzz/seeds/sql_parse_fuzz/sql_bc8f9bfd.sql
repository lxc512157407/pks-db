SELECT typeof(col_a) FROM read_csv(
    '{DATA_DIR}/csv/decimal.csv',
     auto_type_candidates=['NULL', 'DECIMAL', 'VARCHAR'])