INSERT INTO validity_test
    SELECT CASE WHEN range % 7 = 6 THEN NULL ELSE range END
    FROM range(100)