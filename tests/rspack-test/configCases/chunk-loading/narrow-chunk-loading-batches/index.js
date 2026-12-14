import loaders from "./loaders";

it("tracks all import sites through shared cycles across batches", async () => {
  const runtime = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK
    ? __rspack_context
    : __webpack_require__;
  const ensure = runtime.e;
  const calls = [];
  runtime.e = id => {
    calls.push(id);
    return ensure(id);
  };
  try {
    for (const [i, load] of loaders.entries()) {
      const { value } = await load();
      if (i === 0) {
        expect(value).toBe(7);
        expect(calls.splice(0).sort()).toEqual(["items", "other"]);
        continue;
      }
      expect(value).toBe(i % 3 === 0 ? i : i + 3);
      expect(calls.splice(0).sort()).toEqual(
        i % 3 === 0 ? ["items"] : ["items", "left", "right"]
      );
    }
  } finally {
    runtime.e = ensure;
  }
});
