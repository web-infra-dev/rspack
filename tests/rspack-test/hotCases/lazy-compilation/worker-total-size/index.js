// Skip the hot test loader so the proxy identifiers match a normal build.
const load = () => import('!!./t1z.js');
const other = () => import('!!./t8d.js');

it('activates a lazy module when total-size chunk ids are reassigned', async () => {
  const first = __STATS__.modules.find(
    (m) => m.id === './t1z.js!lazy-compilation-proxy',
  );
  expect(first).toBeDefined();
  expect(__STATS__.modules.some((m) => m.id === './t1z.js')).toBe(false);

  await activate(first.identifier);
  const stats = await NEXT_HMR();
  expect(stats.modules.some((m) => m.id === './t1z.js')).toBe(true);
  // The second proxy now shares the worker runtime and reuses the first id.
  const shared = stats.modules.find(
    (m) => m.id === './t8d.js!lazy-compilation-proxy',
  );
  expect(shared.chunks).toEqual(first.chunks);
  expect(
    stats.chunks.find((c) => c.id === first.chunks[0]).runtime,
  ).toHaveLength(2);
});
