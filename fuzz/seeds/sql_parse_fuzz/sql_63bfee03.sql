CREATE TRIGGER my_trigger AFTER INSERT ON my_table UPDATE other_table SET col = 1;
----
Table with name my_table does not exist