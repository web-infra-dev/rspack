exports.value = 42;
Object.defineProperty(exports, "guarded", {
  get() {
    throw new Error("guarded entry only");
  }
});
