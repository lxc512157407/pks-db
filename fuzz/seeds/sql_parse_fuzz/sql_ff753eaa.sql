SELECT filename, trim(content, chr(10))
FROM read_text('{TEST_DIR}/json_partition_dateformat/*/*.json') ORDER BY filename