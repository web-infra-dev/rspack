import * as ns from "./lib";
import * as replaced from "./lib?replaced";

expect(read).toThrow(ReferenceError);
const key = undefined;
function read() {
  return ns[key];
}

it("respects defined and provided values when tracking import keys", () => {
  const { [key]: value } = ns;
  expect(key).toBe("val");
  expect(undefined in ns).toBe(true);
  expect(key in ns).toBe(true);
  expect(read()).toBe(123);
  expect(value).toBe(123);
});

it("keeps exports selected by a replaced built-in", () => {
  const key = String("unused");
  expect(replaced[key]).toBe(123);
});

it("recognizes a guarded import even when usedExports is disabled", () => {
  const missing = "missing";
  expect(missing in ns ? ns.missing() : "absent").toBe("absent");
});
