import * as Icons from "./icons";
import * as Methods from "./icons?methods";

const key = "Camera";

it("tracks a namespace call through a string const without renaming the export", () => {
  expect(Icons[key]()).toBe("camera");
  expect(Icons.unusedUsed).toBe(false);
});

it("keeps the namespace when the method uses this", () => {
  const key = "WithReceiver";
  expect(Methods[key]()).toBe("unused");
});
