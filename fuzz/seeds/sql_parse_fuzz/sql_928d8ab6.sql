CREATE TABLE modes_str AS
SELECT i AS r,
  CASE
    WHEN i < 3 THEN repeat('x', 50)
    WHEN i < 6 THEN repeat('y', 5)
    WHEN i < 9 THEN repeat('z', 100)
    ELSE repeat('y', 5)
  END AS v
FROM range(12) t(i)