import fs from 'node:fs';
import path from 'node:path';

export default function () {
  fs.appendFileSync(path.join(this.rootContext, 'runs.txt'), 'x');
  const contexts = this.getContextDependencies().map((file) =>
    path.basename(file),
  );
  const missing = this.getMissingDependencies().map((file) =>
    path.basename(file),
  );
  return 'export default ' + JSON.stringify({ contexts, missing });
}
