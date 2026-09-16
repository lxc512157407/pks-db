CREATE TABLE decimal_separators2 AS SELECT * FROM read_csv_auto('{DATA_DIR}/csv/decimal_separators/decimal_separators.csv',  column_types={'commas': 'float', 'periods': 'decimal'}, delim=';', decimal_separator='.')
----
Line: 2