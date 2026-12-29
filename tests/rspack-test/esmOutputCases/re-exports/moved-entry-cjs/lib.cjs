exports.value = 42;
exports.run = (_, reject) => reject(new Error("unexpected then"));
Object.defineProperty(exports, "guarded", {
  get() {
    throw new Error("guarded entry only");
  }
});
