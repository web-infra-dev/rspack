import loaders from "./loaders";

it("keeps parent chunks needed by a shared module fallback", async () => {
  await import(/* webpackChunkName: "fed" */ "./tiny");
  expect((await import(/* webpackMode: "weak" */ "./fallback")).value).toBe(2);
  expect((await import(/* webpackChunkName: "fed" */ "demo")).value).toBe(2);
  await import(/* webpackChunkName: "fed" */ "./right");
});

it("tracks cyclic dependencies across 64-site batches", async () => {
  const runtime = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK ? __rspack_context : __webpack_require__;
  const ensure = rstest.spyOn(runtime, "e");
  for (const [i, load] of loaders.entries()) {
    ensure.mockClear();
    expect((await load()).value).toBe(i % 3);
    expect(ensure.mock.calls.flat().sort()).toEqual(i % 3 ? ["items", "left", "right"] : ["items"]);
  }
  ensure.mockRestore();
});
