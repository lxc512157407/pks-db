CREATE TABLE t(v_id TEXT, FOREIGN KEY (v_id) REFERENCES v(id));
----
<REGEX>:Binder Error.*cannot reference a VIEW with a FOREIGN KEY.*