import fs from 'node:fs';

export default function queryLoader() {
  const { counterFile } = this.getOptions();
  fs.appendFileSync(counterFile, 'x');
  return `export default ${JSON.stringify(this.resourceQuery)};`;
}
