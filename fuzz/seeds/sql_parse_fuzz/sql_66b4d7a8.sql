SELECT q.user_id, products.product_id FROM users q
  INNER JOIN products APPROX NEAREST 1 BY SIMILARITY array_cosine_similarity(q.embedding, products.embedding)
  ORDER BY q.user_id