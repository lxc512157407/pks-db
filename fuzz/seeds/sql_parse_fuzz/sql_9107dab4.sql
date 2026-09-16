COPY (
    SELECT {'d': DATE '2026-01-02', 'ts': TIMESTAMP_NS '2026-01-02 03:04:05.123456789'} AS payload
) TO '{TEMP_DIR}/serialize_copy_nested_payload.json'
  (FORMAT JSON, dateformat '%d/%m/%Y', timestampformat '%Y/%m/%d %H:%M:%S.%n')