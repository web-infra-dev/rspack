const changed = require('./changed');
const stable = require('./stable');

it('should only flag the modules processed by the current compilation', async () => {
  expect(stable).toBe('stable');
  expect(changed).toBe(COMPILER_INDEX === 2 ? 'updated' : 'initial');
  if (COMPILER_INDEX < 2) {
    await NEXT_START();
  }
});
