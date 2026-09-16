CREATE TABLE intervals AS
    SELECT range * INTERVAL '1 day' AS iv, range::BIGINT AS i
    FROM range(6144)