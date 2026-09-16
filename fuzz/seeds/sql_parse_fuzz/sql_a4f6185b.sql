COPY (SELECT * from (VALUES
        (['test']::VARIANT),
        (['hello'::VARIANT, NULL, 21]::VARIANT),
    ) t(col)
) to '{TEST_DIR}/not_fully_shredded_list_element.parquet'