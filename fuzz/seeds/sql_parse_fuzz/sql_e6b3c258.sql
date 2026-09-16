CREATE TRIGGER state_before BEFORE INSERT ON state_target FOR EACH STATEMENT
    INSERT INTO state_log SELECT 'before', COUNT(*) FROM state_target