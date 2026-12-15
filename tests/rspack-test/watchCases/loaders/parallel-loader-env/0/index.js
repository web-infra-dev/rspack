it('should see the initial environment in the parallel loader', () => {
  expect(__STATS__.assets.map((asset) => asset.name)).toContain('first.txt');
});
