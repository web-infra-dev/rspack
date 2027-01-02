Object.defineProperty(exports, "value", { value: 42, writable: true });
exports.change = () => { exports.value = 100; };
Object.defineProperty(exports, "guarded", {
  get() {
    throw new Error("entry only");
  }
});
