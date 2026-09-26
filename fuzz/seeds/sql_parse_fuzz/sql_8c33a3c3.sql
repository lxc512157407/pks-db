CREATE TABLE db1.integers(i INTEGER DEFAULT nextval('seq'))
----
a single transaction can only write to a single attached database