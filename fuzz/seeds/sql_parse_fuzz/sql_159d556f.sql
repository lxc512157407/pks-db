SELECT
	SUM(pay) FILTER (WHERE gender = 'male'),
	SUM(pay) FILTER (WHERE gender = 'female'),
	SUM(pay)
FROM issue3105