SELECT row(array_value(1, NULL::INT), 0) IN (
	SELECT * FROM (VALUES (array_value(1, 2), 0)) rhs(a, b)
)