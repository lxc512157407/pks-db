SELECT DISTINCT(table_catalog) = current_database()
FROM information_schema.views
WHERE table_schema = 'scheme' AND table_name = 'emp_dept_view'