CREATE VIEW old_db.regular_view AS
  SELECT q.user_id, t.product_id FROM old_db.users q INNER JOIN old_db.products t ON (TRUE)