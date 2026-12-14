it("loads only the required chunks for imports sharing a name", async () => {
  const calls = [];
  const runtime = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK
    ? __rspack_context
    : __webpack_require__;
  const ensure = runtime.e;
  runtime.e = (...args) => {
    calls.push(args);
    return ensure(...args);
  };

  const check = (...extra) => {
    // Preserve both CSS-only and mixed chunks, as well as the full
    // synchronous closure of weak targets, including the one in box.
    const ids = ["box", "direct", "mixed", "style", "weak-dep", ...extra];
    expect(calls.splice(0).sort()).toEqual(ids.sort().map(id => [id, "high"]));
  };

  try {
    const probe = () => import(/* webpackMode: "weak" */ "./weak");
    await expect(probe()).rejects.toMatchObject({ code: "MODULE_NOT_FOUND" });
    expect(runtime.m[require.resolveWeak("./direct")]).toBeUndefined();

    const tiny = await import(/* webpackChunkName: "box", webpackFetchPriority: "high" */ "./tiny");
    expect(tiny.value).toBe("tiny");
    check();
    expect(document.getElementsByTagName("link").length).toBeGreaterThanOrEqual(2);

    const weak = await probe();
    expect(weak.value).toBe("weak-dep");
    expect(runtime.m[require.resolveWeak("./direct")]).toBeDefined();
    expect(calls).toEqual([]);

    const matcher = await import(/* webpackChunkName: "box" */ "./matcher");
    expect(matcher.value).toBe("match-shared");
    check("shared");

    // The child can rely on heavy being available from its parent.
    const nested = await import(/* webpackChunkName: "box" */ "./nested");
    check("heavy", "shared");
    expect(await nested.load()).toBe("heavy");
    calls.length = 0;

    const plugin = await import(/* webpackChunkName: "box" */ "./plugin");
    expect(plugin.value).toBe("plugin-heavy-mixed-direct");
    check("heavy");

    expect((await import(/* webpackChunkName: "box" */ "./weak")).value).toBe("weak-dep");
    check();
  } finally {
    runtime.e = ensure;
  }
});
