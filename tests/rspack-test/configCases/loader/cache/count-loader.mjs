import fs from 'node:fs';
import path from 'node:path';

export default function countLoader(source) {
  const { counterFile, tag } = this.getOptions();
  fs.mkdirSync(path.dirname(counterFile), { recursive: true });
  fs.appendFileSync(counterFile, `${tag}\n`);
  return source;
}
