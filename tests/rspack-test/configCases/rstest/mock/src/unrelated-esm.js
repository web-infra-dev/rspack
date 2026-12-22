export const mock = () => 'namespace-mock';
export const hoisted = (fn) => fn();
export const rs = {
  mock: () => 'named-mock',
  hoisted: (fn) => fn(),
};
export const helper = {
  mock: () => 'aliased-mock',
  hoisted: (fn) => fn(),
};
export default {
  mock: () => 'default-mock',
  hoisted: (fn) => fn(),
};
