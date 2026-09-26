FROM read_csv('{DATA_DIR}/csv/repromarket.csv',
   columns={
      'email': 'varchar',
      'password': 'varchar'
   },
   all_varchar=true,
   delim=':',
   header=false,
   skip=0,
   null_padding=true,
   ignore_errors=true,
   strict_mode=false
)