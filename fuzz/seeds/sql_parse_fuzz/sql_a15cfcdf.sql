CREATE TRIGGER trg_both_upd AFTER UPDATE ON t
REFERENCING NEW TABLE AS new_rows OLD TABLE AS old_rows
FOR EACH STATEMENT
    INSERT INTO t_both_upd_log SELECT n.id FROM old_rows o JOIN new_rows n ON o.id = n.id