export let value = 1;
export const increment = () => value++;
export { default as opaque } from "./opaque.cjs";
export { other as forwarded } from "./dynamic";
