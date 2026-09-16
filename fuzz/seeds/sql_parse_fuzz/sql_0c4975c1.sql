WITH d AS MATERIALIZED (
  SELECT
    i AS c00,
    i AS c01, i AS c02, i AS c03, i AS c04, i AS c05, i AS c06, i AS c07,
    i AS c08, i AS c09, i AS c10, i AS c11, i AS c12, i AS c13, i AS c14, i AS c15
  FROM range(300000) tbl(i)
)
SELECT (SELECT sum(c00 + c01 + c02 + c03 + c04 + c05 + c06 + c07 +
                   c08 + c09 + c10 + c11 + c12 + c13 + c14 + c15)
        FROM (SELECT * FROM d LIMIT 10)),
       (SELECT sum(c00 + c01 + c02 + c03 + c04 + c05 + c06 + c07 +
                   c08 + c09 + c10 + c11 + c12 + c13 + c14 + c15)
        FROM (SELECT * FROM d LIMIT 10))