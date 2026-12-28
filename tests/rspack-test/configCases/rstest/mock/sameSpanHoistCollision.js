import { result as a } from './sameSpanModA';
import { result as b } from './sameSpanModB';

it('hoists identically spanned mock calls in distinct modules without collision', () => {
  expect(a).toBe('mock_a');
  expect(b).toBe('mock_b');
});
