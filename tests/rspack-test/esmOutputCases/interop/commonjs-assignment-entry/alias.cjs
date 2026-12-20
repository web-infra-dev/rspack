const target = module;
let reads = 0;
target.exports = {
  __esModule: true,
  get default() {
    reads++;
    return {
      value: 46,
      get reads() {
        return reads;
      },
    };
  },
};
