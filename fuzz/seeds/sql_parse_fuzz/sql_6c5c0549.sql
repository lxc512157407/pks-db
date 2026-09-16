SELECT * FROM histogram_values(integers, (i%2)::VARCHAR, technique := 'equi-width')
----
<REGEX>:.*Binder Error.*Unsupported type "VARCHAR" for equi_width_bins.*