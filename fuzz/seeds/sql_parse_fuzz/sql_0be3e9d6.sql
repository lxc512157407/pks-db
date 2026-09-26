SELECT s.shredding_state, s.fully_shredded.a.type, s.fully_shredded.b.type
FROM (SELECT stats(o::VARIANT) s FROM obj LIMIT 1)