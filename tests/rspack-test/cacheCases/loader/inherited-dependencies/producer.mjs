import fs from 'node:fs';
import path from 'node:path';

export default function (source) {
  const { contextDir, missingFile } = this.getOptions();
  fs.appendFileSync(path.join(this.rootContext, 'uncached-runs.txt'), 'x');
  this.addContextDependency(contextDir);
  this.addMissingDependency(missingFile);
  return source;
}
