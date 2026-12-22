import type binding from '@rspack/binding';
import { beforeEach, expect, it, rs } from 'rstack/test';

const { capturedOptions, MockNativeWatcher } = rs.hoisted(() => {
  const capturedOptions: binding.NativeWatcherOptions[] = [];
  class MockNativeWatcher {
    constructor(options: binding.NativeWatcherOptions) {
      capturedOptions.push(options);
    }
  }
  return { capturedOptions, MockNativeWatcher };
});

rs.mock('@rspack/binding', () => ({
  default: {
    NativeWatcher: MockNativeWatcher,
  },
}));

import NativeWatchFileSystem, {
  toJsWatcherPollInterval,
} from '../../src/NativeWatchFileSystem';

beforeEach(() => {
  capturedOptions.length = 0;
});

it('maps boolean poll options like watchpack', () => {
  expect(toJsWatcherPollInterval(true)).toBe(5007);
  expect(toJsWatcherPollInterval(false)).toBeUndefined();
  expect(toJsWatcherPollInterval(undefined)).toBeUndefined();
});

it('maps numeric poll options to valid positive u32 intervals', () => {
  expect(toJsWatcherPollInterval(300)).toBe(300);
  expect(toJsWatcherPollInterval(0.5)).toBe(1);
  expect(toJsWatcherPollInterval(500.9)).toBe(500);
  expect(toJsWatcherPollInterval(0)).toBeUndefined();
  expect(toJsWatcherPollInterval(-100)).toBeUndefined();
  expect(toJsWatcherPollInterval(Number.NaN)).toBeUndefined();
  expect(toJsWatcherPollInterval(Number.POSITIVE_INFINITY)).toBeUndefined();
  expect(toJsWatcherPollInterval(0x1_0000_0000)).toBe(0xffff_ffff);
});

it('passes normalized pollInterval to NativeWatcher', () => {
  const dummyFs = {} as ConstructorParameters<typeof NativeWatchFileSystem>[0];

  new NativeWatchFileSystem(dummyFs).getNativeWatcher({ poll: false });
  new NativeWatchFileSystem(dummyFs).getNativeWatcher({ poll: true });
  new NativeWatchFileSystem(dummyFs).getNativeWatcher({ poll: 300 });
  new NativeWatchFileSystem(dummyFs).getNativeWatcher({ poll: 0 });
  new NativeWatchFileSystem(dummyFs).getNativeWatcher({});

  expect(capturedOptions.map((opt) => opt.pollInterval)).toEqual([
    undefined,
    5007,
    300,
    undefined,
    undefined,
  ]);
});
