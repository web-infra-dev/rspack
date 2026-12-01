import { entry } from './entry.module.css';
import value from './shared.js';

it('should preserve the shared module', () => {
  expect(entry).toBeTruthy();
  expect(value()).toBe(42);
});
