// Fails when the gzipped build (every file in dist/) is over the UI budget (plan §12.1,
// E07 exit criterion). Usage: pnpm size [--max-kb N]
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { gzipSync } from 'node:zlib';

const args = process.argv.slice(2);
const flag = args.indexOf('--max-kb');
const maxKb = flag >= 0 ? Number(args[flag + 1]) : 500;
const dist = join(import.meta.dirname, '..', 'dist');

function files(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

let list;
try {
  list = files(dist);
} catch {
  console.error('dist/ not found: run `pnpm build` first');
  process.exit(1);
}
let total = 0;
for (const file of list.sort()) {
  const size = gzipSync(readFileSync(file), { level: 9 }).length;
  total += size;
  console.log(`${(size / 1024).toFixed(1).padStart(8)} KB  ${relative(dist, file)}`);
}
const totalKb = total / 1024;
console.log(`${totalKb.toFixed(1).padStart(8)} KB  total (gzip), budget ${maxKb} KB`);
if (totalKb > maxKb) {
  console.error(`over budget by ${(totalKb - maxKb).toFixed(1)} KB`);
  process.exit(1);
}
