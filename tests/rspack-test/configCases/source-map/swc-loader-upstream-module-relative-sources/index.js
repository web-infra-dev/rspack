import fs from 'node:fs';
import aOther from './a/lib/other-directory.js';
import aSame from './a/same-directory.js';
import bOther from './b/lib/other-directory.js';
import bSame from './b/same-directory.js';

it('should keep same-named upstream sources of different modules apart', () => {
  const { sources, sourcesContent } = JSON.parse(
    fs.readFileSync(`${__filename}.map`, 'utf-8'),
  );
  const contentOf = (source) => sourcesContent[sources.indexOf(source)];

  expect(contentOf('a/same-directory.ts')).toContain(aSame);
  expect(contentOf('b/same-directory.ts')).toContain(bSame);
  expect(contentOf('a/src/other-directory.ts')).toContain(aOther);
  expect(contentOf('b/src/other-directory.ts')).toContain(bOther);
});
