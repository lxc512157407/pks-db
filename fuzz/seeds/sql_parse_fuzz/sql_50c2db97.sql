select
	(list_variant.my_struct::STRUCT(b VARCHAR, a VARCHAR)).b[1]
from
	list_variant
limit 1