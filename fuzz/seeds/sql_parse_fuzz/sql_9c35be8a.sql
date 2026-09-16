SELECT sum(length(s)) FROM t;
----
IO Error: Failed to scan DICT_FSST string segment: invalid FSST symbol table. Database file appears to be corrupted.