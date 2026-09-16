select percentile_disc(0.25, 0.5) within group(order by i) from generate_series(0,100) tbl(i);
----