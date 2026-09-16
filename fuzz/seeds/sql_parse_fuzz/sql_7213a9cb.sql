CREATE OR REPLACE TABLE big_table AS
SELECT i.range AS col1,
       CAST(random() * 1000 AS INTEGER) AS col2
FROM range(100) i