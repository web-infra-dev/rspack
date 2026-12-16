import fs from 'node:fs';
import path from 'node:path';

export default function (source) {
  fs.appendFileSync(path.join(this.rootContext, 'runs.txt'), 'x');
  return source;
}
