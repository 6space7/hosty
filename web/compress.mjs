// Text assets are embedded gzip-only: smaller binary, no compression work at runtime.
import { readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";

const walk = (dir) => readdirSync(dir).flatMap((n) => (statSync(join(dir, n)).isDirectory() ? walk(join(dir, n)) : [join(dir, n)]));
let total = 0;
for (const file of walk("dist")) {
  if (/latin-ext|-extra-|cyrillic|greek|vietnamese/.test(file)) {
    rmSync(file); // the interface is English; browsers skip missing optional subsets
    continue;
  }
  if (/\.(js|css|html|svg)$/.test(file)) {
    writeFileSync(`${file}.gz`, gzipSync(readFileSync(file), { level: 9 }));
    rmSync(file);
    total += statSync(`${file}.gz`).size;
  } else total += statSync(file).size;
}
console.log(`embedded size ${(total / 1024).toFixed(0)} KB`);
