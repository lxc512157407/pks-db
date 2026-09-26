DELETE FROM full_vector
WHERE split_part(task_id, '/', 2)::INTEGER >= 10