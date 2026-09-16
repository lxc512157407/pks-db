CREATE TABLE mixed_nullable AS
    SELECT CASE
        WHEN range < 2048 THEN CASE WHEN range % 4 = 0 THEN NULL ELSE (range % 3 + 1)::INTEGER END
        ELSE (range % 2 + 4)::INTEGER
    END AS i
    FROM range(6144)