CREATE TEMPORARY TRIGGER trg AFTER INSERT ON t FOR EACH STATEMENT INSERT INTO audit VALUES ('x')
----
<REGEX>:.*Temporary triggers are not supported.*