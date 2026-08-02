const Database = require('better-sqlite3');
const db = new Database('G:/20260726/attack_vectors.db', { readonly: true });

// 1. All distinct categories
console.log('=== ALL CATEGORIES ===');
const cats = db.prepare("SELECT category, COUNT(*) as cnt FROM attack_vectors GROUP BY category ORDER BY cnt DESC").all();
for (const c of cats) {
  console.log(`  ${c.category}: ${c.cnt}`);
}

// 2. All distinct sources
console.log('\n=== ALL SOURCES ===');
const sources = db.prepare("SELECT source, COUNT(*) as cnt FROM attack_vectors GROUP BY source ORDER BY cnt DESC").all();
for (const s of sources) {
  console.log(`  ${s.source}: ${s.cnt}`);
}

// 3. Search for specific attack-related keywords
console.log('\n=== NoSQL / INJECTION ===');
const nosql = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%NoSQL%' OR title LIKE '%注入%' OR title LIKE '%inject%' OR title LIKE '%$ne%' OR title LIKE '%filter%' LIMIT 20").all();
for (const r of nosql) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== ReDoS / REGEX ===');
const redos = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%ReDoS%' OR title LIKE '%regex%' OR title LIKE '%正则%' OR title LIKE '%嵌套%' LIMIT 20").all();
for (const r of redos) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== AUTH / API KEY ===');
const auth = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%auth%' OR title LIKE '%API key%' OR title LIKE '%认证%' OR title LIKE '%api%' LIMIT 20").all();
for (const r of auth) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== SESSION ===');
const sess = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%session%' OR title LIKE '%Session%' OR title LIKE '%伪造%' OR title LIKE '%mcp%' LIMIT 20").all();
for (const r of sess) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== RESOURCE / DOS ===');
const dos = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%DoS%' OR title LIKE '%拒绝服务%' OR title LIKE '%资源%' OR title LIKE '%超大%' OR title LIKE '%递归%' OR title LIKE '%overflow%' LIMIT 20").all();
for (const r of dos) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== ENCODING ===');
const enc = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%编码%' OR title LIKE '%encoding%' OR title LIKE '%UTF%' OR title LIKE '%unicode%' LIMIT 20").all();
for (const r of enc) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== TIMEOUT / SLOWLORIS ===');
const timeout = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%timeout%' OR title LIKE '%slow%' OR title LIKE '%超时%' OR title LIKE '%慢速%' LIMIT 20").all();
for (const r of timeout) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== CONTENT-LENGTH / HEADER ===');
const hdr = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%Content-Length%' OR title LIKE '%header%' OR title LIKE '%头部%' OR title LIKE '%chunked%' LIMIT 20").all();
for (const r of hdr) console.log(`  [${r.source}] ${r.title} (${r.category})`);

console.log('\n=== GRAPH / RELATION ===');
const graph = db.prepare("SELECT id, title, source, category FROM attack_vectors WHERE title LIKE '%graph%' OR title LIKE '%Graph%' OR title LIKE '%relation%' OR title LIKE '%Relation%' OR title LIKE '%图%' LIMIT 20").all();
for (const r of graph) console.log(`  [${r.source}] ${r.title} (${r.category})`);

db.close();
