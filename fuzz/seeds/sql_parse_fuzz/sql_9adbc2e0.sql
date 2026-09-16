CREATE TABLE array_nulls AS
SELECT [i, i, i]::INTEGER[3] AS a
FROM range(99999) t(i)