SELECT * FROM read_csv(
    '{DATA_DIR}/csv/rejects/incorrect_columns/mix_columns.csv',
    columns = {'a': 'INTEGER', 'b': 'INTEGER', 'c': 'INTEGER', 'd': 'INTEGER'},
    store_rejects=true, auto_detect=false, header = 1, strict_mode=True)