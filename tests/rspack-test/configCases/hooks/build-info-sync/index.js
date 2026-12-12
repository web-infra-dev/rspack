import { value } from './entry.js';

it('should compile with Rust buildInfo extras synced to cached JS wrappers', () => {
  expect(value).toBe('ok');
});
