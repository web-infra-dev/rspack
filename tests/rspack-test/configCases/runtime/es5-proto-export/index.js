var fs = require("fs");
var ns = require("./exports");

it("should expose a live __proto__ export without computed properties", function () {
  var source = fs.readFileSync(__filename, "utf-8");
  expect(source).not.toMatch(/\["__proto__"\]\s*:/);
  expect(Object.prototype.hasOwnProperty.call(ns, "__proto__")).toBe(true);
  expect(ns.__proto__).toBe(42);
  ns.increment();
  expect(ns.__proto__).toBe(43);
});
