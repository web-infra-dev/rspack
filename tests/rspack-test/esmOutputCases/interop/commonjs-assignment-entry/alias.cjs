const target = module;
let reads = 0;
target.exports = {
  __esModule: true,
  get default() {
    reads++;
    return { get reads() { return reads; } };
  },
};
