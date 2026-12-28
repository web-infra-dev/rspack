import { a } from './a';
import { b } from './b';

it('loads both modules from the shared chunk', () => {
  expect(a() + b()).toBe('ab');
});
