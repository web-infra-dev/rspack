import fs from 'node:fs';
import card from './components/card.js?block';

const expectedSources = {
  root: 'app/components/components/card.js',
  app: 'components/card.js',
  'two-loaders': 'components/card.js?block',
};

it('should not reuse sources of a compiler with another context or other loaders', () => {
  expect(card).toBe('card');

  const { sources } = JSON.parse(
    fs.readFileSync(`${__filename}.map`, 'utf-8'),
  );
  expect(sources.filter((source) => source.includes('card'))).toEqual([
    expectedSources[COMPILER_NAME],
  ]);
});
