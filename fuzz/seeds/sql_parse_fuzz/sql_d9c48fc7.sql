COPY (SELECT * from (VALUES
        (NULL::VARIANT),
        (NULL::VARIANT),
        (['test']::VARIANT),
        ([21]::VARIANT),
        (NULL::VARIANT)
    ) t(col)
) to '{TEST_DIR}/fully_shredded_list_with_nulls.parquet'