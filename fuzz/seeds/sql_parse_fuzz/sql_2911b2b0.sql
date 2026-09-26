explain with t(a, b) as  (
	select a :: varchar, b :: varchar
	FROM VALUES
	(1, 2),
	(3, 3),
	(5, 6),
	(7, 6) as
	_(a, b) where a <= b
) select a, b from t where a[1] = '1'