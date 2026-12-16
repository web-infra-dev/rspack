exports.default = require("./icons?cjs").Camera;
exports.A = require("./icons?cjs").Camera;
exports.B = 42;
Object.defineProperty(exports, "A", {
  get() {
    return this.B;
  },
});
