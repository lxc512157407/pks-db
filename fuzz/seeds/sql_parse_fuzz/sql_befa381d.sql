COPY (
    SELECT *
            FROM (values(['asdf', 'fdsa']))
            JOIN (values(1),(2)) ON TRUE
) to '{TEST_DIR}/lists.parquet'