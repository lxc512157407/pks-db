SELECT q.user_id, t.product_id FROM users q
  INNER JOIN empty_products t NEAREST 2 BY DISTANCE array_distance(q.embedding, t.embedding)
  ORDER BY q.user_id