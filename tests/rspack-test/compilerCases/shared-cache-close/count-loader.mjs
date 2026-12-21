import fs from 'node:fs';

export default function countLoader(source) {
  const { counterFile } = this.getOptions();
  fs.appendFileSync(counterFile, 'x');
  return source;
}
