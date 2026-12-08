import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'rstack/test';

const source = readFileSync(
  new URL(
    '../../src/runtime/moduleFederationDefaultRuntime.js',
    import.meta.url,
  ),
  'utf8',
);
const createBootstrap = new Function(
  '__module_federation_runtime_require__',
  '__module_federation_bundler_runtime__',
  '__module_federation_runtime_plugins__',
  '__module_federation_remote_infos__',
  source.replace('export default function () {', 'return function () {'),
);

function setup(
  scopes: string[] | undefined,
  supportsDeclaredShareScopes?: boolean,
) {
  const instance = {};
  const runtimeRequire = {
    federation: {} as Record<string, unknown>,
    initializeSharingData: {
      scopeToSharingDataMapping: {},
      ...(scopes === undefined ? {} : { declaredShareScopes: scopes }),
    },
    f: {},
    S: {},
    I: () => true,
  };
  const bundlerRuntime = {
    supportsSharedIdentity: true,
    ...(supportsDeclaredShareScopes === undefined
      ? {}
      : { supportsDeclaredShareScopes }),
    S: {},
    init: () => instance,
  };
  const run = () =>
    createBootstrap(runtimeRequire, { bundlerRuntime }, [], {})();
  return { run, federation: runtimeRequire.federation, instance };
}

describe('declared share scope capability', () => {
  it('preserves unlayered startup without declared support', () => {
    const { run, federation, instance } = setup(undefined);
    run();
    expect(federation.instance).toBe(instance);
    expect(Object.hasOwn(federation, 'declaredShareScopes')).toBe(false);
  });

  for (const scopes of [[], ['default']]) {
    const label = JSON.stringify(scopes);

    it(`requires declared support for ${label}`, () => {
      const { run, federation } = setup(scopes);
      expect(run).toThrow(/bundlerRuntime.supportsDeclaredShareScopes/);
      expect(Object.hasOwn(federation, 'declaredShareScopes')).toBe(false);
    });

    it(`accepts declared support for ${label}`, () => {
      const { run, federation, instance } = setup(scopes, true);
      run();
      expect(federation.instance).toBe(instance);
      expect(federation.declaredShareScopes).toBe(scopes);
    });
  }

  it('requires an explicitly enabled declared capability', () => {
    const { run } = setup([], false);
    expect(run).toThrow(/bundlerRuntime.supportsDeclaredShareScopes/);
  });
});
