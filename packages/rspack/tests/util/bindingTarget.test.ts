import { afterEach, expect, it, rs } from 'rstack/test';

afterEach(() => {
  rs.unstubAllGlobals();
  rs.unstubAllEnvs();
  rs.doUnmock('@rspack/binding');
  rs.resetModules();
});

it('ignores the WASM test flag for native bindings', async () => {
  rs.stubGlobal('IS_BROWSER', false);
  rs.stubEnv('WASM', '0');
  rs.doMock('@rspack/binding', () => ({ default: {} }));

  const { IS_WASI_BINDING, IS_NODE_WASI_BINDING } =
    await import('../../src/util/bindingTarget');
  expect(IS_WASI_BINDING).toBe(false);
  expect(IS_NODE_WASI_BINDING).toBe(false);
});

it.each([false, true])(
  'detects WASI without the WASM test flag (IS_BROWSER=%s)',
  async (isBrowser) => {
    rs.stubGlobal('IS_BROWSER', isBrowser);
    rs.stubEnv('WASM', undefined);
    rs.doMock('@rspack/binding', () => ({
      default: { __napiBindingTarget: 'wasm32-wasi' },
    }));

    const { IS_WASI_BINDING, IS_NODE_WASI_BINDING } =
      await import('../../src/util/bindingTarget');
    expect(IS_WASI_BINDING).toBe(true);
    expect(IS_NODE_WASI_BINDING).toBe(!isBrowser);
  },
);
