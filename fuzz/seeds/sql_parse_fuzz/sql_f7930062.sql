select * from read_csv_auto('{DATA_DIR}/csv/real/ontime_sample.csv', dtypes=[42]) LIMIT 1
----
requires a list of types