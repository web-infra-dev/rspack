it('uses the optional scope record emitted by the compiler', () => {
  const scopes = __webpack_require__.initializeSharingData?.declaredShareScopes;
  expect(scopes).toEqual(__DECLARED_SCOPES__);
  expect(__webpack_require__.federation.declaredShareScopes).toBe(scopes);
  expect(
    Object.hasOwn(__webpack_require__.federation, 'shareScopeDispatch'),
  ).toBe(false);
  expect(
    Object.hasOwn(__webpack_require__.federation, 'additionalShareScopeKeys'),
  ).toBe(false);
  // The external participates in initialization but must not become a local
  // provider scope. Keep its codegen reachable without loading it here.
  const importRemote = () => import('remote/value');
  expect(typeof importRemote).toBe('function');
});

if (__PROVIDER__) {
  it('negotiates the emitted provider through the runtime', async () => {
    await __webpack_require__.I(['second', 'first', 'second']);
    const factory = await __webpack_require__.federation.instance.loadShare(
      'provider',
      {
        customShareInfo: {
          scope: ['second', 'first', 'second'],
          shareConfig: { requiredVersion: false, layer: __PROVIDER_LAYER__ },
        },
      },
    );
    expect(typeof factory).toBe('function');
    expect(factory()).toBe(42);
    expect(factory()).toBe(require('./provider'));
  });
}

if (__CONSUMER__) {
  it('loads a remote provider through the compiled consumer and preserves its identity', async () => {
    const consumer = Object.values(
      __webpack_require__.consumesLoadingData.moduleIdToConsumeDataMapping,
    ).find((entry) => entry.shareKey === 'shared-value');
    expect(consumer.shareScope).toEqual(['second', 'first', 'second']);

    await __webpack_require__.I(consumer.shareScope);
    const shared = (await import('shared-value')).default;
    expect(shared.value).toBe(42);
    expect(shared.scope).toBe('second');
    expect((await import('shared-value')).default).toBe(shared);

    const inspect = (await import('sharedProvider/inspect')).default;
    const provider = inspect();
    expect(provider.declaredShareScopes).toEqual(
      __CONSUMER_LAYER__ === undefined ? undefined : ['first', 'second'],
    );
    expect(provider.scopes.first).toBe(__webpack_require__.S.first);
    expect(provider.scopes.second).toBe(__webpack_require__.S.second);
    const load = async (scope) => {
      const factory = await provider.instance.loadShare('shared-value', {
        customShareInfo: {
          scope: [scope],
          shareConfig: { requiredVersion: false, layer: __CONSUMER_LAYER__ },
        },
      });
      expect(typeof factory).toBe('function');
      return factory();
    };
    expect(await load('second')).toBe(shared);
    // Scope order must win even though the first scope offers a newer version.
    const first = await load('first');
    expect(first.value).toBe(11);
    expect(first.scope).toBe('first');
    expect(first).not.toBe(shared);
  });
}
