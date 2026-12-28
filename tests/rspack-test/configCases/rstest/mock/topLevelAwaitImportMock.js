it('supports top-level await rs.importMock and destructuring defaults on rs.requireMock', async () => {
  const mod = await import('./topLevelAwaitImportMockHelper');
  expect(mod.mocked.value).toBe('mocked_foo');
  expect(mod.destructured).toBe('mocked_foo');
  expect(mod.missing).toBe('baz');
});
