with source as (
	select 
		i, 
		(i + 1) * 3 % 5 as permuted,
		if(permuted = 0, NULL, permuted) as missing
	from (
		from range(5) tbl(i)
		union all 
		select NULL::INTEGER as i
	) t(i)
)
select
	i,
	permuted,
	fill(missing order by permuted asc nulls first) over (order by i) as filled
from source
qualify filled is distinct from permuted