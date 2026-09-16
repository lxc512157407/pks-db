INSERT INTO test SELECT {'a': i} FROM range(0, 10000) tbl(i);
INSERT INTO test SELECT {'a': i} FROM range(22767, 32767) tbl(i);
INSERT INTO test SELECT {'a': 1337} FROM range(2147473647, 2147483647) tbl(i);
INSERT INTO test SELECT {'a': i} FROM range(2147473647, 2147483647) tbl(i)