WITH deleted_stocks(item_id) AS (VALUES (30))
MERGE INTO Stock USING deleted_stocks ON Stock.item_id = deleted_stocks.item_id
WHEN MATCHED THEN DELETE
RETURNING *, merge_action