CREATE TRIGGER t_chain2_parent_b AFTER INSERT ON t_chain2_parent FOR EACH STATEMENT
    INSERT INTO t_chain2_child VALUES (2)