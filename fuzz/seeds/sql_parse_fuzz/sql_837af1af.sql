with base as (
	from (values
		(null),
		('test'),
		(null)
	) t(a)
)
select
	a::UNION(a INTEGER, b BOOLEAN, c VARCHAR)::VARIANT from base