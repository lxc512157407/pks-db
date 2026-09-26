SELECT * FROM read_csv(
    '{DATA_DIR}/csv/rejects/flush.csv',
    columns = {'a': 'DECIMAL'},
    store_rejects = true)