MERGE INTO stock USING buy ON stock.item_id = buy.item_id
WHEN MATCHED THEN UPDATE SET balance = balance + buy.volume
WHEN NOT MATCHED THEN INSERT VALUES (buy.item_id, buy.volume)
RETURNING merge_action, *