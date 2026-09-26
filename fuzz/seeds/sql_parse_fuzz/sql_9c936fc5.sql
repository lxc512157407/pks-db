CREATE TRIGGER my_trigger AFTER INSERT ON my_table INSERT INTO log_table VALUES (1);
----
Table with name my_table does not exist