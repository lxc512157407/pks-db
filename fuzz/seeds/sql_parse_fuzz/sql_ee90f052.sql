COPY (SELECT * from (VALUES
        (21::VARIANT),
        (42::VARIANT),
    ) t(col)
) to '{TEST_DIR}/fully_shredded_primitive.parquet'