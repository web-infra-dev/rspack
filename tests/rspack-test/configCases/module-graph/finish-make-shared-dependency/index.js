const shared = require('./shared');

if (__resourceQuery === '?0') {
  it('links all entries to the shared module before finishMake', () => {
    expect(shared).toBe(42);
  });
}
