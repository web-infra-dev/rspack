export const mock = () => 'namespace-mock';
export const hoisted = (fn) => fn();
export const helper = {
  mock: () => 'aliased-mock',
  hoisted: (fn) => fn(),
};
