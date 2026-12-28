const first = require("./first");
const load = require("./load");

it("refreshes a cached import when a sibling changes the group's priority or required chunks", async () => {
  const ensure = rstest.spyOn(__webpack_require__, "e");
  expect((await load()).value).toBe("tiny");
  const priority = WATCH_STEP === "0" ? "high" : "low";
  const chunks = WATCH_STEP === "2" ? ["heavy", "box"] : ["box"];
  expect(ensure.mock.calls).toEqual(chunks.map(id => [id, priority]));
  ensure.mockRestore();
  if (WATCH_STEP === "2") expect((await first.probe()).value).toBe("heavy");
  expect((await first.load()).value).toBe("heavy");
});
