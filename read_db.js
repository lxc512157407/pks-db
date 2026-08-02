const Database = require('better-sqlite3');
const db = new Database('G:/20260726/attack_vectors.db', { readonly: true });

// List all tables
const tables = db.prepare("SELECT name FROM sqlite_master WHERE type='table'").all();
console.log('TABLES:', tables.map(t => t.name));

for (const t of tables) {
  const tn = t.name;
  console.log(`\n=== TABLE: ${tn} ===`);

  const cols = db.prepare(`PRAGMA table_info(${tn})`).all();
  console.log('  Columns:', cols.map(c => `${c.name} (${c.type})`).join(', '));

  const countRow = db.prepare(`SELECT COUNT(*) as cnt FROM ${tn}`).get();
  console.log('  Row count:', countRow.cnt);

  const rows = db.prepare(`SELECT * FROM ${tn} LIMIT 10`).all();
  console.log('  All rows:');
  for (const r of rows) {
    console.log('   ', JSON.stringify(r));
  }
}

db.close();
