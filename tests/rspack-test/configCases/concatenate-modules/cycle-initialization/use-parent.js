import { run } from './parent';

it('calls price through the local copy of parent', () => {
  expect(run(100)).toBe(110);
});
