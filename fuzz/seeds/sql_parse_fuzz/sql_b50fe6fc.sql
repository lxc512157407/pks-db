SELECT CASE WHEN (a.memory_usage_bytes - b.memory_usage_bytes) < 1500000
            THEN 'ok'
            ELSE error(concat('expected < 1.5MB increase, got ',
                             (a.memory_usage_bytes - b.memory_usage_bytes), ' bytes'))
       END
FROM mem_after a, mem_before b