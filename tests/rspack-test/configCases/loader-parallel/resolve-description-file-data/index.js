import result from './resource.js';

it('materializes descriptionFileData across loader worker RPC', () => {
  expect(result).toEqual({
    resolveName: 'dep-pkg',
    resolveType: 'module',
    getResolveName: 'dep-pkg',
    getResolveType: 'module',
    promiseResEndsWithIndex: true,
  });
});
