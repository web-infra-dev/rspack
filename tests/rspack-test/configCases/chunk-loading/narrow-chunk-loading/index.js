it("loads only the required chunks for imports sharing a name", async () => {
  const runtime = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK ? __rspack_context : __webpack_require__;
  const ensure = rstest.spyOn(runtime, "e");
  const check = (...extra) => {
    // Always keep CSS-only and mixed chunks, weak targets and their dependencies.
    const ids = ["box", "direct", "mixed", "style", "weak-dep", ...extra];
    expect(ensure.mock.calls.toSorted()).toEqual(ids.sort().map(id => [id, "high"]));
    ensure.mockClear();
  };

  const matcher = await import(/* webpackChunkName: "box", webpackFetchPriority: "high" */ "./matcher");
  expect(matcher.value).toMatch(/\.txt$/);
  check("shared");
  expect(document.getElementsByTagName("link").length).toBeGreaterThanOrEqual(2);

  const weak = await import(/* webpackMode: "weak" */ "./weak");
  expect(weak.value).toBe("weak-dep");
  expect(runtime.m[require.resolveWeak("./direct")]).toBeDefined();
  await import(/* webpackChunkName: "box" */ "./weak");
  check();

  // The child relies on its parent to load heavy before it runs.
  const nested = await import(/* webpackChunkName: "box" */ "./nested");
  check("heavy", "shared");
  expect((await nested.load()).value).toBe("heavy");
  ensure.mockClear();

  const plugin = await import(/* webpackChunkName: "box" */ "./plugin");
  expect(plugin.value).toBe("heavy");
  check("heavy");
  ensure.mockRestore();
});
