import loaders from "./loaders";

it("tracks all import sites through shared cycles across batches", async () => {
  const runtime = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK
    ? __rspack_context
    : __webpack_require__;
  const ensure = rstest.spyOn(runtime, "e");
  const check = async (i, expected, ...extra) => {
    ensure.mockClear();
    expect((await loaders[i]()).value).toBe(expected);
    expect(ensure.mock.calls.flat().sort()).toEqual(["init", "items", ...extra]);
  };
  await check(0, 7, "other");
  expect(globalThis.initLoaded).toBe(true);
  expect(globalThis.initExecuted).toBeUndefined();
  for (let i = 1; i < loaders.length; i++) {
    if (i % 3 === 0) await check(i, i);
    else await check(i, i + 3, "left", "right");
  }
  expect(globalThis.initExecuted).toBe(true);
  ensure.mockRestore();
});
