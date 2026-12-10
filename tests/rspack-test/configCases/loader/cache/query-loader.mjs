import fs from 'node:fs';
import path from 'node:path';

export default function queryLoader() {
  const { counterFile } = this.getOptions();
  fs.mkdirSync(path.dirname(counterFile), { recursive: true });
  fs.appendFileSync(counterFile, 'query\n');
  return `export default ${JSON.stringify(this.resourceQuery)};`;
}
