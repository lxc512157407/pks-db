select time_bucket('3 months'::interval, '00:00:00'::time, '-2000000000 months'::interval);
----