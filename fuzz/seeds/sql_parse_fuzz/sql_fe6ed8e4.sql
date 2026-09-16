select sum(distinct value), count(*), count(distinct value), course, type
	from students
	group by course, grouping sets(type)
	order by all