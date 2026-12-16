// Skip the hot test loader so the proxy identifiers match a normal build.
const load = () => import('!!./t1z.js');
const other = () => import('!!./t8d.js');

it('keeps the colliding proxy id when the worker adds a runtime', async () => {
  // These filenames give both compact hashes the same first character.
  const first = __STATS__.modules.find(
    (m) => m.id === './t1z.js!lazy-compilation-proxy',
  );
  expect(first).toBeDefined();
  const second = __STATS__.modules.find(
    (m) => m.id === './t8d.js!lazy-compilation-proxy',
  );
  expect(second).toBeDefined();
  const [firstId] = first.chunks;
  const [secondId] = second.chunks;
  expect(firstId).not.toBe(secondId);
  expect(String(firstId)[0]).toBe(String(secondId)[0]);

  await activate(first.identifier);
  const stats = await NEXT_HMR();
  expect(stats.modules.some((m) => m.id === './t1z.js')).toBe(true);
  const shared = stats.modules.find((m) => m.identifier === second.identifier);
  expect(shared.chunks).toEqual([secondId]);
  expect(stats.chunks.find((c) => c.id === secondId).runtime).toHaveLength(2);
  expect(typeof (await load()).spawn).toBe('function');
});
