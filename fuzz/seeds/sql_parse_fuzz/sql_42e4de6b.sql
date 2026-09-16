MERGE INTO Stock USING Sale ON Stock.item_id = Sale.item_id
WHEN MATCHED AND Sale.volume >= balance THEN DELETE
WHEN MATCHED THEN UPDATE SET balance = balance - Sale.volume
WHEN NOT MATCHED THEN ERROR CONCAT('Sale item with item id ', Sale.item_id, ' not found');
----
Sale item with item id 20 not found