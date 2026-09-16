SELECT e'\xFF' = chr(255);
----
Parser Error: Invalid UTF-8 in escape string literal at byte offset 0: byte mismatch