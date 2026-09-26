explain
select l.c2
from tleft l
left join tright r
on l.c0 >= r.c0
and l.c2 != r.c1
and l.c2