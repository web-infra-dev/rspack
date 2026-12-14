import { expect, it } from 'rstack/test';
import { makePathsRelative } from '../src/util/identifier';

it('relativizes plain paths and preserves identifier separators', () => {
  const relative = makePathsRelative.bindContextCache('/app', {});
  expect(relative('/app/a.js?raw')).toBe('./a.js?raw');
  expect(relative('type|/app/a.js')).toBe('type|./a.js');
  expect(relative('/app/loader!/app/a.js')).toBe('./loader!./a.js');
  expect(relative('type|/app/loader!/app/a.js?raw')).toBe(
    'type|./loader!./a.js?raw',
  );
  expect(relative('!!/app/a.js|')).toBe('!!./a.js|');
  expect(relative('')).toBe('');
  expect(makePathsRelative('C:\\app', 'C:\\app\\a.js', undefined)).toBe(
    './a.js',
  );
});
