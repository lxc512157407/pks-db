SELECT sum(length(STREET)) FROM tbl
----
Data Corruption Error: Failed to read FSST string segment - bitpacking width did not match the stored layout. Database file appears to be corrupted.