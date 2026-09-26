CREATE VIEW csp_pm_i AS
	(SELECT * FROM csp_pm_i_upserts)
	UNION ALL
	(SELECT tbl.order_id, tbl.product_id, tbl.id
	 FROM csp_pm_i_snapshot tbl
	 ANTI JOIN csp_pm_i_deletes d ON tbl.id = d.id)