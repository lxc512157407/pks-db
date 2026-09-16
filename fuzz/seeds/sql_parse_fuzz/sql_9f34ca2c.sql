select ss_items.item_id
from ss_items,cs_items
where ss_items.item_id = cs_items.item_id
group by item_id;
----
ss_items.item_id