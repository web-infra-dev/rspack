import { readAgain, readNamespace, readValue } from './consumer';

it('retains a mangleable namespace in each usage runtime', () => {
  const namespace = readNamespace();
  expect(readAgain()).toBe(namespace);
  expect(Object.keys(namespace).sort()).toEqual([
    'canMangle',
    'increment',
    'visibleValue',
  ]);
  expect(namespace.__esModule).toBe(true);
  expect(namespace.canMangle).toBe(true);
  const previous = readValue();
  namespace.increment();
  expect(readAgain().visibleValue).toBe(previous + 1);
});
