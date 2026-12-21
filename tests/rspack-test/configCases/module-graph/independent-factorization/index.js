globalThis.builtEntries ??= new Set();
globalThis.builtEntries.add(__resourceQuery);

if (__resourceQuery === '?0') {
  it('builds a module while sibling factories are waiting', () => {
    expect(globalThis.builtEntries.size).toBe(128);
  });
}
