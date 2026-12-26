import fs from 'node:fs';
import path from 'node:path';

export default {
  findBundle() {
    return ['runtime.js', 'main.js'];
  },
  afterExecute(options) {
    const bundle = fs.readFileSync(
      path.join(options.output.path, 'main.js'),
      'utf-8',
    );
    expect(bundle).toMatchFileSnapshotSync(
      path.join(import.meta.dirname, '__snapshot__', 'main.js.txt'),
    );
  },
};
