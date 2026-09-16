with source as (
	select 
		i, 
		i * 3 % 5 as permuted,
		if(permuted = {nulled}, NULL, permuted) as missing
	from range(5) tbl(i)
)
select
	i,
	permuted,
	fill(missing order by permuted) over (order by i) as filled
from source
qualify filled <> permuted