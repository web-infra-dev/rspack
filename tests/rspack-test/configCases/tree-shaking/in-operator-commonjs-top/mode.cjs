if (process.env.NODE_ENV === "production") {
  module.exports = require("./flag.mjs");
} else {
  module.exports = require("./other.mjs");
}
