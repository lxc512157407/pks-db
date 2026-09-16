SELECT CASE rowid WHEN 4096 THEN 'preserved' WHEN 2048 THEN 'dense-renumbered' ELSE CAST(rowid AS VARCHAR) END
FROM rowid_gap_old_storage_idx.t WHERE i = 4096