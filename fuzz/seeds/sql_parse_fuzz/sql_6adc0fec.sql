CREATE OR REPLACE FUNCTION transpose(lst) AS (
	SELECT list_transform(range(1, 1 + length(lst[1])),
		j -> list_transform(range(1, length(lst) + 1),
			i -> lst[i][j]
		)
	)
);
----
<REGEX>:Binder Error.*Deprecated lambda arrow.*