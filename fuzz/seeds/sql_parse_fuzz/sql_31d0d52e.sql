ATTACH '{TEST_DIR}/encrypted_default_cipher.duckdb' AS encrypted (ENCRYPTION_KEY 'asdf', ENCRYPTION_CIPHER 'GCM');
----
with a different cipher (GCM) than the one used to create it (CTR)