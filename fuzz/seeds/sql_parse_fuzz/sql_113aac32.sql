CREATE TRIGGER tr AFTER UPDATE OF j ON t INSERT INTO audit VALUES (1);
----
<REGEX>:.*write-write conflict.*