// Using the CommonJS exports receiver makes Rspack invoke factories with .call().
this.load = () => import('virtual-package');

it('rejects a missing import again after removing its virtual mock', async () => {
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
  delete require.cache['virtual-package'];
  await expect(load()).rejects.toMatchObject({
    code: 'MODULE_NOT_FOUND',
    message: "Cannot find module 'virtual-package'",
  });
});

it('reads a module supplied through require.cache', async () => {
  const load = () => import('cache-only-package');
  const entry = { exports: { value: 'cached' } };
  require.cache['cache-only-package'] = entry;
  try {
    expect(await load().then((cached) => cached.value)).toBe('cached');

    const error = new Error('cached exports getter failed');
    Object.defineProperty(entry, 'exports', {
      get() {
        throw error;
      },
    });
    await expect(load()).rejects.toBe(error);
    expect(require.cache['cache-only-package']).toBe(entry);
  } finally {
    delete require.cache['cache-only-package'];
  }
});
