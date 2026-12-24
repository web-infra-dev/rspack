import fs from 'node:fs';
import data from './data.json';

it('should preserve array indices and the observed length when pruning JSON', () => {
  expect(data.rows[1].name).toBe('kept');
  expect(data.rows.length).toBe(3);
  expect(data.codes[1]).toBe('ok');

  const source = fs.readFileSync(__filename, 'utf8');
  expect(source).toMatch(/\[0,"ok"\]/);
  expect(source).not.toMatch(/unused-(first|property|last|code|tail)/);
});
