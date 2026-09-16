select l.k100 as lid, r.k100 as rid
from tleft l 
right join tleft r 
on r.b100 < l.e100
and l.k100 + r.k100 < 10
order by 2, 1