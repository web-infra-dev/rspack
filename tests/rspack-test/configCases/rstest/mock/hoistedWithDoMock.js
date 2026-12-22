import { rs } from '@rstest/core';
import { value as barValue } from './src/bar';

const hoistedDoMock = rs.hoisted(() => {
  rs.doMock('./src/foo', () => ({ value: 'from_hoisted_doMock' }));
  return 'ran';
});

it('allows non-hoisted rs.doMock inside rs.hoisted and rs.mock inside test callbacks', async () => {
  rs.mock('./src/bar', () => ({ value: 'from_it_mock' }));

  expect(hoistedDoMock).toBe('ran');
  expect(barValue).toBe('from_it_mock');
  const foo = await import('./src/foo');
  expect(foo.value).toBe('from_hoisted_doMock');
});
