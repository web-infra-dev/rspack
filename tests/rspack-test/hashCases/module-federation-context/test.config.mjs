import fs from 'node:fs';
import path from 'node:path';

const statsOptions = {
  all: false,
  hash: true,
  modules: true,
  chunks: true,
  ids: true,
  assets: true,
};

/** @type {import('@rspack/test-tools').THashCaseConfig} */
export default {
  validate(stats) {
    expect(stats.hasErrors()).toBe(false);
    for (let index = 0; index < stats.stats.length; index += 2) {
      const [a, b] = stats.stats.slice(index, index + 2);
      const jsonA = a.toJson(statsOptions);
      const jsonB = b.toJson(statsOptions);

      expect(jsonA.hash).toBe(jsonB.hash);
      expect(jsonA.modules.map((m) => m.id).sort()).toEqual(
        jsonB.modules.map((m) => m.id).sort(),
      );
      expect(jsonA.chunks.map((c) => c.id).sort()).toEqual(
        jsonB.chunks.map((c) => c.id).sort(),
      );
      expect(jsonA.chunks.map((c) => c.hash).sort()).toEqual(
        jsonB.chunks.map((c) => c.hash).sort(),
      );

      // Preserve external @module-federation/manifest identifier token layout
      // while shortening readable module names against compiler.context.
      const consumeA = jsonA.modules.find(
        (m) =>
          m.moduleType === 'consume-shared-module' &&
          m.identifier.includes(' shared-lib@'),
      );
      const provideA = jsonA.modules.find(
        (m) =>
          m.moduleType === 'provide-module' &&
          m.identifier.includes(' shared-lib@'),
      );
      expect(consumeA.identifier).toMatch(
        /^consume shared module \(default\) shared-lib@\^1\.0\.0 \(singleton\) \(fallback: /,
      );
      expect(consumeA.identifier.split(' ')[4]).toBe('shared-lib@^1.0.0');
      expect(consumeA.name).toBe(
        'consume shared module (default) shared-lib@^1.0.0 (singleton) (fallback: ./shared.js)',
      );
      expect(provideA.identifier).toMatch(
        /^provide shared module \(default\) shared-lib@1\.0\.0 = /,
      );
      expect(provideA.identifier.split(' ')[4]).toBe('shared-lib@1.0.0');
      expect(provideA.name).toBe(
        'provide shared module (default) shared-lib@1.0.0 = ./shared.js',
      );

      const assets = (json) => json.assets.map((asset) => asset.name).sort();
      expect(assets(jsonA)).toEqual(assets(jsonB));
      for (const asset of assets(jsonA)) {
        const contentA = fs.readFileSync(
          path.join(a.compilation.outputOptions.path, asset),
          'utf8',
        );
        const contentB = fs.readFileSync(
          path.join(b.compilation.outputOptions.path, asset),
          'utf8',
        );
        expect(contentA).toBe(contentB);
        expect(contentA).not.toContain(a.compilation.options.context);
        expect(contentB).not.toContain(b.compilation.options.context);
      }
    }
  },
};
