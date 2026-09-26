with cte as (
  select *,
	  rank() over (order by something_easy_to_typo_wrong) as rk
  from customers
  where age <= 42
)
select *
from zipcodes
join cte
using (city);
----
something_easy_to_type_wrong