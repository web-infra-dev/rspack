import { readFileSync } from 'node:fs';
import path from 'node:path';

function readAssets(stats, index) {
  const { assetsByChunkName, outputPath } = stats.toJson({
    assets: true,
    outputPath: true,
  });
  const { app, runtime } = assetsByChunkName;
  const [shared, copy] = ['shared', 'copy'].map((name) => {
    const [file] = assetsByChunkName[name];
    const code = readFileSync(path.join(outputPath, file), 'utf8');
    const url = code.match(/sourceMappingURL=(\S+)/)[1];
    const map = JSON.parse(
      readFileSync(path.join(outputPath, url), 'utf8'),
    );
    expect(map.file).toBe(
      index < 4 ? file.replace(/[0-9a-f]{16}/, 'x'.repeat(16)) : file,
    );
    return { file, code, url, map };
  });
  return { app, runtime, shared, copy };
}

export default {
  validate(stats) {
    expect(stats.toJson({ errors: true }).errors).toEqual([]);
    const [named, namedNext, standalone, standaloneNext, provisional, provisionalNext] =
      stats.stats.map(readAssets);

    for (const [before, after] of [
      [named, namedNext],
      [standalone, standaloneNext],
    ]) {
      expect(before.app).not.toEqual(after.app);
      expect(before.runtime).toEqual(after.runtime);
      expect(before.shared).toEqual(after.shared);
      expect(before.copy).toEqual(after.copy);
    }

    expect(named.shared.url).not.toBe(named.copy.url);
    expect(standalone.shared.file).not.toBe(standalone.copy.file);
    expect(standalone.shared.url).toBe(standalone.copy.url);

    expect(provisional.shared.file).not.toBe(provisionalNext.shared.file);
    expect(provisional.shared.url).not.toBe(provisionalNext.shared.url);
  },
};
