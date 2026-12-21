import fs from 'node:fs';
import path from 'node:path';

export default function rightLoader() {
  const { value, counterFile, tag = 'right' } = this.getOptions();
  fs.mkdirSync(path.dirname(counterFile), { recursive: true });
  fs.appendFileSync(counterFile, `${tag}\n`);
  return `export default ${JSON.stringify(value)};`;
}
