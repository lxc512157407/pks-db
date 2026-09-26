create table scd2_non_null as 
select 
  range as range_start,
  case when date_part('year', range) < 2023 then range + interval 4 month - interval 1 day else '2099-01-01' end as range_end,
  n
from calendar
cross join generate_series(1, 85) as n