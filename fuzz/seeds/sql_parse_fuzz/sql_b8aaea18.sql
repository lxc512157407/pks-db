SELECT count(*) FROM partial_segment
WHERE split_part(task_id, '/', 2)::INTEGER >= 10000