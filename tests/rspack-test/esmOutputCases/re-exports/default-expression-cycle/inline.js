import snapshot from "self";
export { default } from "./constant.js";

export let early;
try {
  early = snapshot;
} catch (error) {
  early = error.name;
}
