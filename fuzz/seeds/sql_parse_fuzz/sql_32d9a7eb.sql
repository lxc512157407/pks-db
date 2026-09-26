CREATE TRIGGER trg_upd1 AFTER INSERT ON t_upd1 FOR EACH ROW
    UPDATE target_upd1 SET val = val + 1 WHERE id = NEW.id;
----
Not implemented Error: UPDATE trigger bodies in FOR EACH ROW triggers are not yet supported