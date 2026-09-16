select count(*), course, type
	from students
	group by grouping sets (grouping sets(course), grouping sets(type))
	order by 1, 2, 3