import fs from 'node:fs';
import fileName from './components/file-name.js';
import projectRelative from './components/project-relative.js';

it('should run the transformed modules', () => {
  expect(fileName).toBe('file-name');
  expect(projectRelative).toBe('project-relative');
});

it('should not duplicate the directory of project-relative upstream sources', () => {
  const { sources } = JSON.parse(
    fs.readFileSync(`${__filename}.map`, 'utf-8'),
  );
  expect(
    sources.filter((source) => source.includes('components')).sort(),
  ).toEqual(['components/file-name.js', 'components/project-relative.js']);
});
