import loaded from "./module-loaded";
import "./eval?unused";
import "./cjs";

console.log(loaded, require("./module-id"), loaded);
import("./eval");
