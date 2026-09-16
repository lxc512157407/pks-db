SELECT * FROM read_csv(
    '{DATA_DIR}/csv/rejects/frankstein/nightmare.csv',
    columns = {'a': 'INTEGER', 'b': 'INTEGER', 'c': 'VARCHAR'},
    store_rejects = true, auto_detect=false, header = 1, max_line_size=20, strict_mode=true)