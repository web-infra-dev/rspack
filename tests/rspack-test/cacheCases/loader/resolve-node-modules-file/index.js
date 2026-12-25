import custom from './loader.mjs?custom!./src/request.txt';
import special from './loader.mjs!./special/request.txt';
import resolved from './loader.mjs!./src/request.txt';

it('resolves a closer package when a node_modules path becomes a directory', async () => {
  if (COMPILER_INDEX < 2) {
    expect(resolved).toBe('./node_modules/pkg.js');
    expect(custom).toBe('./vendor/pkg.js');
    expect(special).toBe('./node_modules/pkg.js');
    await NEXT_START();
  } else {
    expect(resolved).toBe('./src/node_modules/pkg.js');
    expect(custom).toBe('./src/vendor/pkg.js');
    expect(special).toBe('./special/node_modules/pkg.js');
  }
});
