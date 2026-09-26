FROM read_csv('{DATA_DIR}/csv/evil_nullpadding.csv', buffer_size=20, quote = '"')
----
The Parallel CSV Reader currently does not support a full read on this file.