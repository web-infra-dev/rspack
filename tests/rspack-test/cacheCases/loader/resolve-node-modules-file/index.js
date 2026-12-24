import resolved from './loader.mjs!./src/request.txt';

it('resolves a closer package when a node_modules file becomes a directory', async () => {
  if (COMPILER_INDEX === 0) {
    expect(resolved).toBe('./node_modules/pkg.js');
    await NEXT_START();
  } else {
    expect(resolved).toBe('./src/node_modules/pkg.js');
  }
});
