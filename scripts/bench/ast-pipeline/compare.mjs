import fs from 'node:fs';
import path from 'node:path';
import { Script } from 'node:vm';
import { gzipSync, brotliCompressSync, constants } from 'node:zlib';
import { strict as assert } from 'node:assert';
import { experiments } from '../../../packages/rspack/dist/index.js';
const [base, action] = process.argv.slice(2);
const chunks = JSON.parse(
  fs.readFileSync(
    path.join(base, action === 'emitted' ? 'emitted.json' : 'chunks.json'),
  ),
).sort((a, b) => (a.file < b.file ? -1 : 1));
const read = (dir, file) => fs.readFileSync(path.join(base, dir, file), 'utf8');
if (action === 'classic') {
  const inputs = chunks.map(({ file }) => read('chunks', file));
  const start = process.hrtime.bigint();
  const outputs = inputs.map((js) =>
    experiments.swc.minifySync(js, {
      module: false,
      ecma: 5,
      compress: { passes: 2, ecma: 5 },
      mangle: true,
      format: { comments: false },
    }),
  );
  const elapsed_ns = Number(process.hrtime.bigint() - start);
  fs.mkdirSync(path.join(base, action), { recursive: true });
  outputs.forEach(({ code, diagnostics }, i) => {
    assert.equal(diagnostics?.length ?? 0, 0);
    fs.writeFileSync(path.join(base, action, chunks[i].file), code);
  });
  console.log(
    JSON.stringify({ mode: action, count: chunks.length, elapsed_ns }),
  );
} else {
  assert(chunks.some((x) => x.initial));
  for (const dir of action === 'emitted' ? ['out'] : ['classic', 'minify']) {
    const zero = () => ({ count: 0, bytes: 0, gzip: 0, brotli: 0 });
    const initial = zero(),
      all = zero();
    for (const x of chunks) {
      const js = read(dir, x.file);
      if (dir === 'minify')
        for (const output of ['restored', 'direct'])
          assert(read(output, x.file) === js, x.file);
      new Script(js);
      const bytes = Buffer.byteLength(js);
      const gzip = gzipSync(js, { level: 9 }).length;
      const brotli = brotliCompressSync(js, {
        params: { [constants.BROTLI_PARAM_QUALITY]: 11 },
      }).length;
      for (const stat of x.initial ? [initial, all] : [all]) {
        stat.count++;
        stat.bytes += bytes;
        stat.gzip += gzip;
        stat.brotli += brotli;
      }
    }
    console.log(JSON.stringify({ dir, initial, all }));
  }
}
