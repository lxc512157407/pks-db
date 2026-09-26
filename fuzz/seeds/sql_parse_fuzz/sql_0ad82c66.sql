WITH t(x) AS (SELECT x)
SELECT *
FROM  range(10) AS _(x), LATERAL (SELECT * FROM t);
----