import { getArrow } from './lib';

it('should use the swc target of its own compiler', () => {
  expect(getArrow().toString().includes('=>')).toBe(EXPECT_ARROW);
});
