// 一次性脚本：按 crate 聚合实现成熟度标记（矩阵页数据源），用后即删
const fs = require('fs');
process.chdir('F:/datachain/pks-db');
const full = fs.readFileSync('full_files.txt', 'utf8').split('\n').filter(Boolean);
const partial = fs.readFileSync('partial_files.txt', 'utf8').split('\n').filter(Boolean);
const byCrate = {};
const count = (list, tag) => {
  for (const f of list) {
    const norm = f.split('\\').join('/');
    const m = norm.match(/crates\/([a-z0-9-]+)\//);
    if (!m) continue;
    byCrate[m[1]] = byCrate[m[1]] || { full: 0, partial: 0 };
    byCrate[m[1]][tag]++;
  }
};
count(full, 'full');
count(partial, 'partial');
const rows = Object.entries(byCrate)
  .sort((a, b) => (b[1].full + b[1].partial) - (a[1].full + a[1].partial))
  .map(([c, v]) => `| ${c} | ${v.full} | ${v.partial} | ${v.full + v.partial} |`)
  .join('\n');
fs.writeFileSync('crate_maturity.txt', rows + '\n');
console.log(rows);
