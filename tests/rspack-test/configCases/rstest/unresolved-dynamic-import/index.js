// Using the CommonJS exports receiver makes Rspack invoke factories with .call().
this.load = () => import('virtual-package');

it('rejects missing imports and resolves runtime mocks', async () => {
  const { load } = this;
  for (let attempt = 0; attempt < 2; attempt++) {
    await expect(load()).rejects.toMatchObject({
      code: 'MODULE_NOT_FOUND',
      message: "Cannot find module 'virtual-package'",
    });
  }

  __webpack_modules__['virtual-package'] = (module) => {
    module.exports = { value: 'mock' };
  };
  expect(await load().then((mock) => mock.value)).toBe('mock');

  delete __webpack_modules__['virtual-package'];
  expect(await load().then((cached) => cached.value)).toBe('mock');

  const error = new Error('cached exports getter failed');
  Object.defineProperty(require.cache['virtual-package'], 'exports', {
    get() {
      throw error;
    },
  });
  await expect(load()).rejects.toBe(error);
});
