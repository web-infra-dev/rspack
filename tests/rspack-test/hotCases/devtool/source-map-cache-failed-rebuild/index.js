it('reuses only matching source maps after a processAssets failure', async () => {
  // Fail before map generation, then retry the original entries.
  await expect(NEXT_HMR()).rejects.toThrow('intentional processAssets failure');
  await NEXT_HMR();

  // REPORT fails after caching the swapped maps. Retry, then restore the original entries.
  await expect(NEXT_HMR()).rejects.toThrow('intentional processAssets failure');
  await NEXT_HMR();
  await NEXT_HMR();

  // Replace both maps, reuse them, then restore the old entries.
  await NEXT_HMR();
  await NEXT_HMR();
  await NEXT_HMR();
});
