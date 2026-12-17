import fs from 'node:fs';
import path from 'node:path';

export default function modeLoader() {
  const { counterFile } = this.getOptions();
  fs.mkdirSync(path.dirname(counterFile), { recursive: true });
  fs.appendFileSync(counterFile, 'mode\n');
  return `export default ${JSON.stringify(this.mode)};`;
}
