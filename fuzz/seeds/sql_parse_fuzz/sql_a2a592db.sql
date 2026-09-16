SELECT * FROM read_csv(
    '{DATA_DIR}/csv/rejects/unquoted/unquoted_new_line.csv',
    columns = {'a': 'VARCHAR', 'b': 'INTEGER'},
    store_rejects=true, auto_detect=false, header = 1, quote = '"', escape = '"', strict_mode=true)