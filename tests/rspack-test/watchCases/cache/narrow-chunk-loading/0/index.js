const first = require("./first");
const load = require("./load");

it("refreshes a cached import when a sibling changes the group's priority or required chunks", async () => {
  const calls = [];
  const ensure = __webpack_require__.e;
  __webpack_require__.e = (...args) => {
    calls.push(args);
    return ensure(...args);
  };
  try {
    expect((await load()).value).toBe("tiny");
    const priority = WATCH_STEP === "0" ? "high" : "low";
    const expected = [["box", priority]];
    if (WATCH_STEP === "2") {
      expected.unshift(["heavy", priority]);
      expect((await first.probe()).value).toBe("heavy");
    }
    expect(calls).toEqual(expected);
  } finally {
    __webpack_require__.e = ensure;
  }
  expect((await first.load()).value).toBe("heavy");
});
