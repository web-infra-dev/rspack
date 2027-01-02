import css from './index.css';

it('should lower optional chaining for the older browser in either target order', () => {
  const getTitle = (card) => card?.title;
  expect(getTitle({ title: 'hello' })).toBe('hello');
  expect(getTitle(null)).toBeUndefined();
  expect(getTitle.toString()).not.toContain('?.');
});

it('should flatten CSS nesting for the older browser in either target order', () => {
  expect(css).toContain('.card .title');
});
