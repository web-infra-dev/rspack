export * from './lib.js'
import './directive-dependency.mjs'
;(() => {
  it('should terminate a module that only has a directive', () => {
    expect(1).toBe(1);
  });
})()
