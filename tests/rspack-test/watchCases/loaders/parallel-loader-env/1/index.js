it('should see the updated environment in the parallel loader', () => {
  expect(__STATS__.assets.map((asset) => asset.name)).toContain('second.txt');
});
