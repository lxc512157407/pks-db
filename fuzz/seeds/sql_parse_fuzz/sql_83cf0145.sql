SELECT * FROM left_table l
ANTI JOIN right_table r ON l.id = r.id AND l.amount + r.budget > 1100