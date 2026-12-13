import { step } from './dep';

it('should run watch step', () => {
  expect(step).toBe(Number(WATCH_STEP));
});
