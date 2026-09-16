ATTACH '{TEST_DIR}/encrypted.duckdb' AS encrypted (ENCRYPTION_KEY 'asdf', ENCRYPTION_CIPHER '');
----
Binder Error: "" is not a valid cipher. Try 'GCM' or 'CTR'.