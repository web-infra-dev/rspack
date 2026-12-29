let count = 0;
Object.defineProperty(exports, "nested", {
  enumerable: true,
  get() {
    count++;
    return require("./dep.mjs");
  }
});
exports.getCount = () => count;
