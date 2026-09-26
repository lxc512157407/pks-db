CREATE MACRO arithmetic
	(a, b, mult := 1) AS (a + b) * mult,
	(a, b, c, division := 1) AS  (a + b + c) / division