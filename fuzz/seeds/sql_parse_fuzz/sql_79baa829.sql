SELECT * FROM files, read_csv(files.data);
----
<REGEX>:.*does not support lateral join column parameters.*