import { test as base, expect } from './base';
import { type PathInfoFixtures, pathInfoFixtures } from './pathInfo';
import { type RspackFixtures, rspackFixtures } from './rspack';
import { fileActionFixtures } from './fileAction';

const test = base
  .extend<PathInfoFixtures>(pathInfoFixtures)
  .extend<RspackFixtures>(rspackFixtures)
  .extend(fileActionFixtures);

export { test, expect };
