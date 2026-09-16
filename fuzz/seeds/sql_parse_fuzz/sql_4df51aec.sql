FROM read_csv(
    '{DATA_DIR}/csv/mixed_timestamps.csv',
    auto_detect = false,
    header = true,
     columns = {
      'A': 'INTEGER',
      'B': 'TIMESTAMP',
    },
    timestampformat = '%m/%d/%Y %H:%M:%S',
    ignore_errors = true
)