import { createRequire } from 'node:module';
import path from 'node:path';

const require = createRequire(import.meta.url);

export default {
  findBundle: () => [],
  validate(_stats, _stderr, options) {
    const { output } = Array.isArray(options) ? options[0] : options;
    const library = require(path.join(output.path, output.filename));

    expect(library.exportedSymbol).toBe(Symbol);
    expect(library[Symbol.toStringTag]).toBe('Module');
  },
};
