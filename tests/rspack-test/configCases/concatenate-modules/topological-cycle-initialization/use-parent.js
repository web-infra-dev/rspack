import { run } from './parent';

it('keeps parent as a root when two entries use it', () => {
  expect(run(100)).toBe(110);
});
