select
	sum(i) FILTER (WHERE j == 5),
	sum(distinct i),
	sum(j) FILTER (WHERE i == 5)
from tbl