exports.run = function () {
  const v = 1
  require("./a.mjs").a
  return v + require("./a.mjs").a;
};

exports.parenthesized = function () {
  let count = 0
  count++
  (require("./a.mjs").a && count++)
  return count;
};

exports.directive = function () {
  "use strict"
  require("./b.mjs").text.trim()
  return "done";
};
