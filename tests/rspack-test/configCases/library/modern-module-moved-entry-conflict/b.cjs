require("./dep.cjs").value = 2;
exports.value = require("./dep.cjs").value;
