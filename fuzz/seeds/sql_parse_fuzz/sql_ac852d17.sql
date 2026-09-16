select my_func(range) OVER () 
from range(2);
----
Window function macro bodies must contain exactly one aggregate function