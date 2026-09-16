select i, sum(i) over (w) as smoothed 
from integers 
window w AS (order by i rows between 1 preceding and 1 following) 
order by i;
----
frame clause