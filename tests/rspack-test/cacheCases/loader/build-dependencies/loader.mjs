import fs from 'node:fs';
import path from 'node:path';

export default function (source) {
  const root = this.rootContext;
  const config = path.join(root, 'config.mjs');
  const directory = path.join(root, 'tracked-dir');
  const missing = path.join(root, 'missing.txt');
  const secondOnly = path.join(root, 'second-only.txt');
  const file = path.join(root, 'file-dep.txt');
  const isEntry = this.resourcePath.endsWith('entry.js');
  const read = (file) => fs.readFileSync(file, 'utf8').trim();
  fs.appendFileSync(path.join(root, 'runs.txt'), 'x');

  // Both modules register the same dependencies in opposite orders.
  const deps = isEntry
    ? [config, directory, missing]
    : [missing, directory, config, secondOnly];
  for (const dep of deps) this.addBuildDependency(dep);
  this.addDependency(file);

  const meta = {
    cfg: read(path.join(root, 'config-helper.mjs')),
    dirItems: fs
      .readdirSync(directory)
      .sort()
      .map((name) => name + ':' + read(path.join(directory, name))),
    missingVal: fs.existsSync(missing) ? read(missing) : 'absent',
    fileVal: read(file),
  };
  if (!isEntry) meta.secondOnlyVal = read(secondOnly);
  return source + '\nexport const meta = ' + JSON.stringify(meta);
}
