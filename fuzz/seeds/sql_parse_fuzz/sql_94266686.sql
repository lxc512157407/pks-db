insert into insertconflicttest as i values (23, 'Avocado', 0) on conflict (key) do update set other = 1
# deparse whole row var in WHERE and SET clauses: