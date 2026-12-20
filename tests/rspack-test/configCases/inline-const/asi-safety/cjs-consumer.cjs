exports.run = function () {
  const v = 1
  require("./a.mjs").a
  return v + require("./a.mjs").a;
};
