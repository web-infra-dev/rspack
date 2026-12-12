import first from 'external-first';
import second from 'external-second';

it('isolates lazy descriptionFileData snapshots across externals getResolve calls', () => {
  expect(first.seenType).toBe('module');
  expect(first.promiseMatches).toBe(true);
  expect(second.seenType).toBe('module');
  expect(second.promiseMatches).toBe(true);
});
