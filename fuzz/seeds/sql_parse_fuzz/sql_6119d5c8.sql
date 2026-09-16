select 
	current_timestamp - interval 1 {unit} = ago(interval 1 {unit}),
	current_timestamp - interval 1 {unit} = ago('1 {unit}')