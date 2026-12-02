import { experiments } from '@rspack/core';
import { describe, expect, it } from 'rstack/test';

const SOURCE = `
globalThis.run = function () {
  try {
    return globalThis.work();
  } catch (unusedErr) {
    console.log("err");
    return null;
  }
};
`;

describe('experiments.swc.minify', () => {
  it('inherits top-level ecma when compress is omitted, boolean, empty, or an object', async () => {
    const omitted = await experiments.swc.minify(SOURCE, { ecma: 2022 });
    expect(omitted.code).toContain('catch{');

    const boolTrue = experiments.swc.minifySync(SOURCE, {
      ecma: 2022,
      compress: true,
    });
    expect(boolTrue.code).toContain('catch{');

    const emptyObj = experiments.swc.minifySync(SOURCE, {
      ecma: 2022,
      compress: {},
    });
    expect(emptyObj.code).toContain('catch{');

    const nonEmptyObj = experiments.swc.minifySync(SOURCE, {
      ecma: 2022,
      compress: {
        drop_console: true,
      },
    });
    expect(nonEmptyObj.code).toContain('catch{');
    expect(nonEmptyObj.code).not.toContain('console.log');

    const explicitOverride = experiments.swc.minifySync(SOURCE, {
      ecma: 2022,
      compress: {
        ecma: 5,
      },
    });
    expect(explicitOverride.code).toContain('catch(');
    expect(explicitOverride.code).not.toContain('catch{');
  });
});
