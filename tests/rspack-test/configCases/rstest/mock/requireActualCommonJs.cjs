const { rs } = require('@rstest/core');

rs.mockRequire('./src/foo');

it('loads the original module through the CommonJS Rstest API', () => {
  expect(require('./src/foo').value).toBe('mocked_foo');
  expect(rs.requireActual('./src/foo').value).toBe('foo');
});

it('leaves other bindings named rs alone', () => {
  const { rs } = require('./src/unrelated-api.cjs');
  const read = (rs) => rs.requireActual('./src/foo');
  expect(rs.requireActual('./src/foo')).toBe('local');
  expect(read(rs)).toBe('local');
});

it('leaves a shadowed require alone', () => {
  function read(require) {
    const { rs } = require('@rstest/core');
    return rs.requireActual('./src/foo');
  }
  expect(read(() => require('./src/unrelated-api.cjs'))).toBe('local');
});
