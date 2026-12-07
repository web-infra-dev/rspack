import { payload } from './payload';

const lib = {
  fromObject: (v) => {
    unreachable(v);
  },
};
const tuple = [
  (v) => {
    unreachable(v);
  },
];

const { fromObject } = lib;
const [fromArray] = tuple;

export const fromObjectResult = fromObject(payload);
export const fromArrayResult = fromArray(payload);
