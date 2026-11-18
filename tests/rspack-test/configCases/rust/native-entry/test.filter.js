const { spawnSync } = require("child_process");

module.exports = () => spawnSync("cargo", ["--version"]).status === 0;
