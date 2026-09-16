SELECT column0 like '%one%' and column0 like '%two%' as success FROM read_csv('{DATA_DIR}/csv/one_r_n_two.csv',new_line ='\n', strict_mode = TRUE, HEADER = FALSE)
----
Disable the parser's strict mode (strict_mode=false) to allow reading rows that do not comply with the CSV standard.