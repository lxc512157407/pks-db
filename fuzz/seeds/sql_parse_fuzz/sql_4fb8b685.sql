COPY test TO '{TEMP_DIR}/test_reorder.csv' (FORCE_QUOTE (col_c, col_d));
----
"force_quote" expected to find col_d, but it was not found in the table