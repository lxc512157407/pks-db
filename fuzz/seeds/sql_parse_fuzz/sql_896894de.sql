select
	range,
	count(*) as n
from scd2
inner join calendar
		on range between range_start and ifnull(range_end,'2099-01-01')
group by range
order by range