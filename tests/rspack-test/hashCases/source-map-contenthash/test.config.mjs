import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';

function readAssets(stats, standalone) {
  const { assetsByChunkName, outputPath } = stats.toJson({
    assets: true,
    outputPath: true,
  });
  const { app, runtime, shared } = assetsByChunkName;
  const [file] = shared;
  const code = readFileSync(path.join(outputPath, file), 'utf8');
  const url = code.match(/sourceMappingURL=(\S+)/)[1];
  const map = readFileSync(path.join(outputPath, url), 'utf8');
  const hash = createHash('sha256').update(map).digest('hex');
  expect(JSON.parse(map).file).toBe('shared-xxxxxxxxxxxxxxxx.js');
  expect(url).toBe(
    standalone ? `${hash}.map` : file.replace('.js', `-${hash.slice(0, 16)}.js.map`),
  );
  return { app, runtime, shared: { file, code, url, map } };
}

function checkAppChange(before, after, standalone) {
  const a = readAssets(before, standalone);
  const b = readAssets(after, standalone);
  expect(a.app).not.toEqual(b.app);
  expect(a.runtime).toEqual(b.runtime);
  expect(a.shared).toEqual(b.shared);
}

export default {
  validate(stats) {
    expect(stats.hasErrors()).toBe(false);
    const [namedBefore, namedAfter, standaloneBefore, standaloneAfter] =
      stats.stats;
    checkAppChange(namedBefore, namedAfter, false);
    checkAppChange(standaloneBefore, standaloneAfter, true);
  },
};
