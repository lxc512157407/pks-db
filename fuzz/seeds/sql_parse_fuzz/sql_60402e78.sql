CREATE TABLE t AS
         SELECT CASE
                    WHEN range < 2048 THEN 'aaa' || range::VARCHAR
                    WHEN range < 4096 THEN 'mmm' || range::VARCHAR
                    ELSE 'zzz' || range::VARCHAR
                END AS s
         FROM range(6144)