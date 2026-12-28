import fs from 'node:fs';
import fileName from './components/file-name.js';
import plainA from './components/plain.js?a';
import plainB from './components/plain.js?b';
import projectRelative from './components/project-relative.js';

it('should run the transformed modules', () => {
  expect(fileName).toBe('file-name');
  expect(projectRelative).toBe('project-relative');
  expect([plainA, plainB]).toEqual(['plain', 'plain']);
});

it('should not duplicate the directory of project-relative upstream sources', () => {
  const { sources } = JSON.parse(
    fs.readFileSync(`${__filename}.map`, 'utf-8'),
  );
  expect(
    sources.filter((source) => source.includes('components')).sort(),
  ).toEqual([
    'components/file-name.js',
    'components/plain.js',
    'components/project-relative.js',
  ]);
});
