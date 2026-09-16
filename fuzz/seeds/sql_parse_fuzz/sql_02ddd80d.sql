select upper(col1)
from (
	select *
	from t1
	union
	select *
	from t2
) d