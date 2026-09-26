SELECT * FROM integers WHERE i=(SELECT i, i + 2 FROM integers)
----