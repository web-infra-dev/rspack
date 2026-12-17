it('keeps the same bundle across rebuilds', () => {
  expect(__STATS__.children).toHaveLength(2);
});
