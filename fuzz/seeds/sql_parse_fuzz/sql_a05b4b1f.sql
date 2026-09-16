ALTER TABLE t RENAME COLUMN j TO k;
----
<REGEX>:.*write-write conflict.*