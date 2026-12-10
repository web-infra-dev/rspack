it('should execute mixed main and parallel loader chains in order', async () => {
  const expected = [
    {
      phase: 'normal',
      name: 'main-4',
      parallel: false,
      pitchData: {
        name: 'main-4',
        parallel: false,
        remainingLen: 1,
        previousLen: 4,
      },
    },
    {
      phase: 'normal',
      name: 'parallel-3',
      parallel: true,
      pitchData: {
        name: 'parallel-3',
        parallel: true,
        remainingLen: 2,
        previousLen: 3,
      },
    },
    {
      phase: 'normal',
      name: 'parallel-nopitch-2',
      parallel: true,
      pitchData: null,
    },
    {
      phase: 'normal',
      name: 'parallel-nopitch-1',
      parallel: true,
      pitchData: null,
    },
    {
      phase: 'normal',
      name: 'main-0',
      parallel: false,
      pitchData: {
        name: 'main-0',
        parallel: false,
        remainingLen: 5,
        previousLen: 0,
      },
    },
  ];
  const expectedSecond = [
    {
      phase: 'normal',
      name: 'main-5',
      parallel: false,
      pitchData: {
        name: 'main-5',
        parallel: false,
        remainingLen: 1,
        previousLen: 5,
      },
    },
    {
      phase: 'normal',
      name: 'parallel-nopitch-2',
      parallel: true,
      pitchData: null,
    },
    {
      phase: 'normal',
      name: 'parallel-nopitch-1',
      parallel: true,
      pitchData: null,
    },
    {
      phase: 'normal',
      name: 'main-0',
      parallel: false,
      pitchData: {
        name: 'main-0',
        parallel: false,
        remainingLen: 6,
        previousLen: 0,
      },
    },
  ];
  const first = require('./fixture?mixed-1');
  expect(first.entries).toEqual(expected);
  const second = await first.loadSecond();
  expect(second.default).toEqual(expectedSecond);
});

it('should short-circuit pitching across parallel and main chains', () => {
  expect(require('./fixture?pitch-shortcircuit')).toEqual([
    {
      phase: 'pitch-return',
      name: 'parallel-2',
      parallel: true,
    },
    {
      phase: 'normal',
      name: 'parallel-nopitch-1',
      parallel: true,
      pitchData: null,
    },
    {
      phase: 'normal',
      name: 'main-0',
      parallel: false,
      pitchData: {
        name: 'main-0',
        parallel: false,
        remainingLen: 5,
        previousLen: 0,
      },
    },
  ]);
});

it('should serialize additionalData from main across native passthrough to parallel', () => {
  const result = require('./fixture?passthrough');
  expect(result.parallel).toBe(true);
  expect(result.content.trim()).toBe('raw-content:from-main');
  expect(result.additionalData).toEqual({
    fromMain: 'ok',
    count: 42,
  });
});

it('should serialize additionalData from main pitch to parallel', () => {
  expect(require('./fixture?pitch-additional')).toEqual({
    parallel: true,
    content: 'from-main-pitch',
    additionalData: {
      fromPitch: true,
      count: 7,
    },
  });
});

it('should serialize additionalData from parallel across native passthrough back to main', () => {
  const result = require('./fixture?parallel-to-main');
  expect(result.parallel).toBe(false);
  expect(result.content.trim()).toBe('raw-content:from-parallel');
  expect(result.additionalData).toEqual({
    fromParallel: 'ok',
    nested: [1, 2, 3],
  });
});
