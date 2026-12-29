it(`should not leak internal cross-entry exports (${__PREFIX__})`, async () => {
  const apiMod = await import(/* webpackIgnore: true */ `./${__PREFIX__}api.mjs`);
  const mainMod = await import(/* webpackIgnore: true */ `./${__PREFIX__}main.mjs`);
  const defaultEntryMod = await import(
    /* webpackIgnore: true */ `./${__PREFIX__}defaultEntry.mjs`
  );
  const plainEntryMod = await import(
    /* webpackIgnore: true */ `./${__PREFIX__}plainEntry.mjs`
  );
  const reexportConsumerMod = await import(
    /* webpackIgnore: true */ `./${__PREFIX__}reexportConsumer.mjs`
  );
  const cycleAMod = await import(
    /* webpackIgnore: true */ `./${__PREFIX__}cycleA.mjs`
  );
  const cycleBMod = await import(
    /* webpackIgnore: true */ `./${__PREFIX__}cycleB.mjs`
  );

  expect(Object.keys(apiMod)).toEqual(['step']);
  expect(Object.keys(mainMod).sort()).toEqual(['getApi', 'read']);
  expect(Object.keys(mainMod.getApi())).toEqual(['step']);

  expect(mainMod.read()).toBe(0);
  apiMod.step();
  expect(mainMod.read()).toBe(1);
  mainMod.getApi().step();
  expect(mainMod.read()).toBe(2);

  expect(Object.keys(defaultEntryMod).sort()).toEqual(['default', 'inc']);
  expect(Object.keys(plainEntryMod).sort()).toEqual(['default', 'orig']);
  expect(Object.keys(reexportConsumerMod).sort()).toEqual([
    'aliasedPlainDefault',
    'aliasedStep',
    'bumpCount',
    'defaultNs',
    'indirectRead',
    'readDefaultCount',
    'renamedPlain',
  ]);
  expect(reexportConsumerMod.renamedPlain()).toBe('plain');
  expect(reexportConsumerMod.aliasedPlainDefault()).toBe('plain-default');
  expect(plainEntryMod.orig()).toBe('plain');
  expect(plainEntryMod.default()).toBe('plain-default');
  expect(Object.keys(reexportConsumerMod.defaultNs).sort()).toEqual([
    'default',
    'inc',
  ]);

  expect(reexportConsumerMod.readDefaultCount()).toBe(0);
  expect(reexportConsumerMod.bumpCount()).toBe(1);
  expect(defaultEntryMod.default()).toBe(1);

  expect(reexportConsumerMod.indirectRead()).toEqual({
    keys: ['step'],
    value: 2,
  });
  reexportConsumerMod.aliasedStep();
  expect(mainMod.read()).toBe(3);

  expect(Object.keys(cycleAMod)).toEqual(['a']);
  expect(Object.keys(cycleBMod).sort()).toEqual(['b', 'callA']);
  expect(cycleBMod.callA()).toBe('a:b');
});
