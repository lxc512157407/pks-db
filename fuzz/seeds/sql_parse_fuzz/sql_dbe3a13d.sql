WITH c(i) AS MATERIALIZED (VALUES (1), (2), (2), (NULL)), b(i) AS (VALUES (2), (3), (NULL))
SELECT count(*) FROM c RIGHT JOIN b ON c.i=b.i