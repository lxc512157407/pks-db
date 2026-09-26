CREATE TRIGGER trg_on_sqlite AFTER INSERT ON sqlite_db.my_ext_table FOR EACH STATEMENT
    INSERT INTO sqlite_db.my_ext_audit VALUES ('inserted');
----
Triggers are not supported for this table type