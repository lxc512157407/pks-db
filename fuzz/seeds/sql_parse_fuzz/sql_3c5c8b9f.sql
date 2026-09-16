ATTACH '{TEST_DIR}/encrypted.duckdb' AS encrypted (ENCRYPTION_KEY 42);
----
Binder Error: "42" is not a valid key. A key must be of type VARCHAR