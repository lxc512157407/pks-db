select sum(distinct value) FILTER (where value % 10 != 0), count(*), course, type, sum(distinct value)
        from students
        group by grouping sets((course, type), (type))
        order by all