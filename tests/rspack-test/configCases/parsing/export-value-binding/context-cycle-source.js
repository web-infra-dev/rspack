export const value = "initialized";
const context = require.context(".", false, /^\.\/context-cycle\.js$/);
export const result = context("./context-cycle.js").value;
