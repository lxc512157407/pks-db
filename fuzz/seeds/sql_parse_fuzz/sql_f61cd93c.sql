SELECT count(*) FROM (
    SELECT i, row_number() OVER () AS rn
    FROM read_csv(['{TEST_DIR}/csv_ra_0.csv.gz', '{TEST_DIR}/csv_ra_1.csv.gz', '{TEST_DIR}/csv_ra_2.csv.gz'])
) WHERE i + 1 <> rn