const { rs, rstest } = require('@rstest/core');

rs.mockRequire('./src/foo');

it('loads the original module through the CommonJS Rstest API', () => {
  expect(rstest.requireActual('./src/foo').value).toBe('foo');
  const readMock = () => rs.requireMock('./src/foo');
  expect(readMock().value).toBe('mocked_foo');
  expect(require('./src/foo').value).toBe('mocked_foo');
  expect(rs.requireActual('./src/foo').value).toBe('foo');
});

it('transforms non-hoisted CommonJS mock calls in expressions', () => {
  const mockBar = () => rstest.doMockRequire('./src/bar', () => ({ value: 'mocked bar' }));
  mockBar();
  expect(require('./src/bar').value).toBe('mocked bar');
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

it('preserves calls on unrelated CommonJS and dynamic import bindings', async () => {
  const rs = require('./src/unrelated-api.cjs');
  expect(rs.requireActual('./src/foo')).toBe('local');
  const { rstest } = await import('./src/unrelated-api.cjs');
  expect(rstest.requireActual('./src/foo')).toBe('local');
  expect(() => {
    rstest.resetModules();
  }).toThrow('local reset');
  const result = rstest.requireMock('./src/foo');
  expect(result).toBe('local mock');
});

it('recognizes direct CommonJS API properties and destructuring from rstack/test', () => {
  const rs = require('@rstest/core').rs;
  expect(rs.requireActual('./src/foo').value).toBe('foo');
  {
    const { rs: rstest } = require('rstack/test');
    expect(rstest.requireActual('./src/foo').value).toBe('foo');
  }
});

it('only recognizes an unshadowed CommonJS require', () => {
  expect(require('./src/shadowed-require').result).toBe('local');
  expect(typeof require('./src/strict-esm.mjs').read).toBe('function');
});

it('recognizes stable var bindings and preserves reassigned bindings', () => {
  var { rs } = require('@rstest/core');
  expect(rs.requireActual('./src/foo').value).toBe('foo');
  {
    let { rstest } = require('@rstest/core');
    rstest = require('./src/unrelated-api.cjs').rstest;
    expect(rstest.requireActual('./src/foo')).toBe('local');
  }
});

it('preserves reads of a conditionally initialized var', () => {
  function read(enabled) {
    if (enabled) var { rs } = require('@rstest/core');
    return rs.requireActual('./src/foo');
  }
  expect(() => read(false)).toThrow(TypeError);
});
