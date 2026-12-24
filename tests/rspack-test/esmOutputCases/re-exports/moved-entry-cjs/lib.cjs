exports.value = 42;
exports.run = resolve => resolve(42);
Object.defineProperty(exports, "guarded", {
  get() {
    throw new Error("guarded entry only");
  }
});
