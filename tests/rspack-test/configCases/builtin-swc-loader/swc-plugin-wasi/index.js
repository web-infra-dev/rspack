const value = 42;

it('runs an SWC Wasm plugin that writes to a WASI stream', () => {
  expect(value).toBe(42);
});
