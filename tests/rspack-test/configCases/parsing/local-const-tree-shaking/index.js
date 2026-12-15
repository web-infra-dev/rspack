import * as Icons from "./icons";
import * as Methods from "./icons?methods";

const key = "Camera";

it("tracks namespace reads and calls through a string const", () => {
  const Icon = Icons[key];
  expect(Icon()).toBe("camera");
  expect(Icons[key]()).toBe("camera");
  expect(Icons.unusedUsed).toBe(false);
});

it("keeps the namespace only when the call needs its receiver", () => {
  const key = "WithReceiver";
  const method = Icons[key];
  expect(method.call({ Unused: "local" })).toBe("local");
  expect(Methods[key]).toBe(method);
  expect(Methods[key]()).toBe("unused");
});
