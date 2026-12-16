import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';

/** @type {import('@rspack/test-tools').THashCaseConfig} */
export default {
  validate(stats) {
    assert.equal(stats.hasErrors(), false);
    const [a, b] = stats.stats.map(child => {
      const { assetsByChunkName, outputPath } = child.toJson({
        assets: true,
        outputPath: true,
      });
      const [file] = assetsByChunkName.shared;
      const code = readFileSync(path.join(outputPath, file), 'utf8');
      const url = code.match(/sourceMappingURL=(\S+)/)[1];
      const map = JSON.parse(readFileSync(path.join(outputPath, url), 'utf8'));
      assert.equal(map.file, file);
      return { ...assetsByChunkName, url };
    });
    assert.notDeepEqual(a.app, b.app);
    assert.deepEqual(a.runtime, b.runtime);
    assert.deepEqual(a.shared, b.shared);
    assert.equal(a.url, b.url);
  },
};
