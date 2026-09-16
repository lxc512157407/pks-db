FROM read_csv(
    '{TEST_DIR}/fuzz_4379.csv',
    columns={
        'date': 'DATE',
        'datetime': 'TIMESTAMPTZ',
        'time': 'TIME',
        'timestamp': 'TIMESTAMP',
        'time_tz': 'TIMETZ'
    },
    null_padding=true,
    store_rejects=true)