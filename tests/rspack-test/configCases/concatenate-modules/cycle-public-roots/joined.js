import { start } from './start';
import { read } from './reader';

it('joins the entire cycle when both importers belong to the same group', () => {
  expect(start(3)).toBe('ABCA');
  expect(read(3)).toBe('BCAB');
});
