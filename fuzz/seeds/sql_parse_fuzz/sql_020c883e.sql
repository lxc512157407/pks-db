CREATE TABLE fk_19990_temp_data AS
    SELECT *
    FROM (VALUES (1, 1), (2, 3)) AS t(data_id, reference_id)