COPY (SELECT * from (VALUES
        (NULL::VARIANT),
        (NULL::VARIANT),
        (['test']::VARIANT),
        (['hello', 'world']::VARIANT),
        (21::VARIANT),
        (NULL::VARIANT)
    ) t(col)
) to '{TEST_DIR}/not_fully_shredded_list.parquet'