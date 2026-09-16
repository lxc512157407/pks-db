SELECT * FROM read_csv(
    '{DATA_DIR}/csv/error/mismatch/bad.csv',
    columns = {'col0': 'INTEGER', 'col1': 'INTEGER', 'col2': 'VARCHAR'},
    ignore_errors=true,
    rejects_table='csv_rejects_table',
    rejects_limit=-1)
----
REJECTS_LIMIT: cannot be negative