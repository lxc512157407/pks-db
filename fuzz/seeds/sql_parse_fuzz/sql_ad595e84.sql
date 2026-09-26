CREATE VIEW v1 AS SELECT * FROM dontexist
----
<REGEX>:.*Catalog Error.*does not exist.*