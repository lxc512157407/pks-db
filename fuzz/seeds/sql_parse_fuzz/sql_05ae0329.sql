PREPARE s2965 AS
WITH temp_first AS (
    SELECT * FROM "user"
    WHERE "name" = ?
), temp_second AS (
    SELECT * FROM "user"
    WHERE "name" = ?
)
SELECT * FROM temp_second