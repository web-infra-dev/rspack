import fs from 'node:fs';
import path from 'node:path';

export default function countCssLoader(source) {
  const { counterFile, color = 'crimson' } = this.getOptions();
  fs.mkdirSync(path.dirname(counterFile), { recursive: true });
  fs.appendFileSync(counterFile, 'css-filter\n');
  return source.replaceAll('COLOR', color);
}
