MERGE INTO Stock USING (VALUES (6, 12)) new_accounts(item_id, balance) USING (item_id)
WHEN NOT MATCHED THEN INSERT