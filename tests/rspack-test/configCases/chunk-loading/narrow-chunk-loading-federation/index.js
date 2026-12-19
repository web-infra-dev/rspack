it("keeps parent dependencies for a shared module fallback loaded by a chunk handler", async () => {
  await import(/* webpackChunkName: "box" */ "./tiny");

  // The handler registers the fallback before the consumer runs.
  const fallback = await import(/* webpackMode: "weak" */ "./fallback");
  expect(fallback.value).toBe("fallback-heavy");
  const consumer = await import(/* webpackChunkName: "box" */ "demo-shared");
  expect(consumer.value).toBe("fallback-heavy");
  await import(/* webpackChunkName: "box" */ "./heavy");
});
