// Generate two production builds with the same number of modules, requests
// and package targets. Only the number of importers per directory changes.
// Run with: node scripts/bench/resolve.mjs
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '../../.bench/resolve');
const packages = Array.from({ length: 6 }, (_, i) => `pkg-${i}`);
const source = packages
  .map((name, i) => `import v${i} from "${name}";`)
  .join('\n');

for (const groupSize of [16, 1]) {
  const context = path.join(root, `group-${groupSize}`);
  for (const [i, name] of packages.entries()) {
    const dir = path.join(context, 'node_modules', name);
    mkdirSync(dir, { recursive: true });
    writeFileSync(
      path.join(dir, 'package.json'),
      JSON.stringify({ name, exports: { import: './index.js' } }),
    );
    writeFileSync(path.join(dir, 'index.js'), `export default ${i};`);
  }

  const imports = [];
  for (let i = 0; i < 3200; i++) {
    const dir = `src/components/group-${Math.floor(i / groupSize)}`;
    if (i % groupSize === 0) {
      mkdirSync(path.join(context, dir), { recursive: true });
    }
    const file = `${dir}/item-${i}.js`;
    imports.push(`import "./${file}";`);
    writeFileSync(
      path.join(context, file),
      `${source}\nconsole.log(${i}, ${packages.map((_, j) => `v${j}`).join(', ')});`,
    );
  }
  writeFileSync(path.join(context, 'index.js'), imports.join('\n'));
  writeFileSync(
    path.join(context, 'rspack.config.mjs'),
    "export default { mode: 'production', cache: false, entry: './index.js' };\n",
  );
  console.log(context);
}
