exports.other = 123;
Object.defineProperty(exports, "value", {
  enumerable: true,
  get() { return this.other; }
});
