SELECT list_extract('1', 9223372036854775807);
----
Out of Range Error: Substring offset outside of supported range (> 4294967295)