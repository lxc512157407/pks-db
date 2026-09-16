select course, count(*) from students group by cube (grouping_sets (course)) order by 1, 2;
----