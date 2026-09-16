CREATE TRIGGER upd_after AFTER UPDATE ON upd_target FOR EACH STATEMENT
    INSERT INTO upd_log SELECT 'after', val FROM upd_target WHERE id = 1