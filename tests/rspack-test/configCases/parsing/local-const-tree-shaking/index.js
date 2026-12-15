import * as Icons from "./icons";
import * as Methods from "./icons?methods";
import * as Barrel from "./barrel";
import * as CommonJS from "./forward.cjs";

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

it("keeps CommonJS defaults and getters even when they forward ESM bindings", () => {
  const defaultKey = "default";
  const getterKey = "A";
  expect(CommonJS[defaultKey].B).toBe(42);
  expect(CommonJS[getterKey]).toBe(42);
  expect(Barrel[getterKey]).toBe(42);
});
