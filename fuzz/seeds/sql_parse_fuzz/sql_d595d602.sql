create table numerics as
	select range r, random()
	from range(10000)
	union all values (NULL, 0.1), (NULL, 0.5), (NULL, 0.9)
	order by 2