import { expect, it } from 'rstack/test';
import path from 'node:path';
import {
  absolutify,
  contextify,
  makePathsRelative,
} from '../src/util/identifier';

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

it('converts loader requests while keeping empty segments and queries', () => {
  const relative = contextify.bindContextCache('/app', {});
  const absolute = absolutify.bindContextCache('/app', {});
  expect(relative('/app/file.js?raw')).toBe('./file.js?raw');
  expect(relative('!!/app/loader!/app/file.js?raw')).toBe(
    '!!./loader!./file.js?raw',
  );
  expect(absolute('./file.js')).toBe(path.join('/app', 'file.js'));
  expect(absolute('!!pkg!./file.js')).toBe(
    `!!pkg!${path.join('/app', 'file.js')}`,
  );
});
