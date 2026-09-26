select
	col1,
	col2,
	col3
from t1
	join t2
	on t1.col1 = t2.col3
group by rollup(col1, col2, col3) order by 1, 2 ,3