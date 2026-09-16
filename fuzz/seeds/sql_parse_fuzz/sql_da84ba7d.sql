SELECT quantile_disc(d::{type}, [0.1, 0.5, 0.9])
FROM range(0,100) tbl(d)