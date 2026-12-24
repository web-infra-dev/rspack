const loadRoutes = () => Promise.all([import('./route1.js'), import('./route2.js')]);

it('should compile and execute shared small css with expected splitChunks minSize semantics', async () => {
  const [r1, r2] = await loadRoutes();
  expect(r1.default.route).toBe(1);
  expect(r2.default.route).toBe(2);
  expect(typeof r1.default.box).toBe('string');
  expect(r1.default.box).toBe(r2.default.box);
  expect(r1.default.label).toBe('small-js');
  expect(typeof r1.default.icon).toBe('string');
});
