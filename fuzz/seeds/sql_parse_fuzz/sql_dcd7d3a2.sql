INSERT INTO tmp_edges
    from '{DATA_DIR}/parquet-testing/upsert_bug.parquet'
    ON CONFLICT DO UPDATE SET
        from_v = excluded.from_v