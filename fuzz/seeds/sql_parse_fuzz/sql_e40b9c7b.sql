MERGE INTO Stock USING (VALUES (10, 30)) new_accounts(item_id, balance) USING (item_id)
WHEN MATCHED THEN UPDATE SET *