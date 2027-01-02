import { afterEach, expect, it, rs } from 'rstack/test';

afterEach(() => {
  rs.unstubAllGlobals();
  rs.unstubAllEnvs();
  rs.doUnmock('@rspack/binding');
  rs.resetModules();
});

it('keeps the native binding active when WASM is set', async () => {
  rs.stubGlobal('IS_BROWSER', false);
  rs.stubEnv('WASM', '0');
  rs.doMock('@rspack/binding', () => ({ default: {} }));

  const { isWasmBinding } = await import('../../src/util/isWasmBinding');
  expect(isWasmBinding()).toBe(false);
});

it('detects a WASI fallback without the WASM environment variable', async () => {
  rs.stubGlobal('IS_BROWSER', false);
  rs.stubEnv('WASM', undefined);
  rs.doMock('@rspack/binding', () => ({
    default: { __napiBindingTarget: 'wasm32-wasi' },
  }));

  const { isWasmBinding } = await import('../../src/util/isWasmBinding');
  expect(isWasmBinding()).toBe(true);

  rs.stubGlobal('IS_BROWSER', true);
  expect(isWasmBinding()).toBe(false);
});
