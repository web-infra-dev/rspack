const styles = require('./cjs.css');

it('should load cjs-required plain css importing a css module', () => {
  expect(styles).toBeDefined();
});
