SELECT count(i) FROM read_csv(
    ['{TEST_DIR}/csv_ra_rejects_0.csv', '{TEST_DIR}/csv_ra_rejects_1.csv', '{TEST_DIR}/csv_ra_rejects_2.csv'],
    columns={'i': 'INTEGER'}, header=false, buffer_size=65536, store_rejects=true)