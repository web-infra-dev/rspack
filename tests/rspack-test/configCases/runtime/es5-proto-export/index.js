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

it("should preserve __proto__ when a reexporting module shadows Object", function () {
  var reexports = require("./shadow");
  expect(reexports.Object).toBe(1);
  expect(reexports.__proto__).toBe(42);
});

it("should preserve a fixed __proto__ value", function () {
  expect(require("./constant").__proto__).toBe(42);
});

it("should reexport when ProvidePlugin injects Object", function () {
  var injected = require("./injected");
  expect(injected.provided).toBe(globalThis.Object);
  expect(injected.__proto__).toBe(42);
});

it("should reexport when Object is a free alias", function () {
  var aliased = require("./alias");
  expect(aliased.alias).toBe(URL);
  expect(aliased.__proto__).toBe(42);
});
