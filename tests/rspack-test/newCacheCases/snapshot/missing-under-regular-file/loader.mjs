import fs from 'node:fs';
import path from 'node:path';

export default function () {
  const target = path.join(this.context, 'parent', 'missing.js');
  if (fs.existsSync(target)) {
    this.addDependency(target);
    return 'export default "present";';
  }
  this.addMissingDependency(target);
  return 'export default "missing";';
}
