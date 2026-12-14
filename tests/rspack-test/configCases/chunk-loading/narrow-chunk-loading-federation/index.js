it("keeps parent dependencies for a shared module fallback loaded by a chunk handler", async () => {
  const tiny = await import(/* webpackChunkName: "box" */ "./tiny");
  expect(tiny.value).toBe("tiny");

  // Loading box already registered the fallback, even though the consumer
  // has not run yet. The fallback relies on heavy being in the parent.
  const fallback = await import(/* webpackMode: "weak" */ "./fallback");
  expect(fallback.value).toBe("fallback-heavy");
  const consumer = await import(/* webpackChunkName: "box" */ "./consumer");
  expect(consumer.value).toBe("fallback-heavy");
  const sibling = await import(/* webpackChunkName: "box" */ "./sibling");
  expect(sibling.value).toBe("heavy");
});
