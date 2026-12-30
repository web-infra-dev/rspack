module.exports = {
  constant: 1,
  echo: (value) => value,
  createFunction: () => () => {},
  fail() {
    throw Object.assign(new RangeError('out of range'), {
      code: 'E_RANGE',
      uncloneable: () => {},
    });
  },
  async failAggregate() {
    const first = Object.assign(new Error('first'), { uncloneable: () => {} });
    throw new AggregateError([first, new Error('second')], 'several');
  },
  failPrimitive() {
    throw 'plain text';
  },
  failUndefined() {
    throw undefined;
  },
};
