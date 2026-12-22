import { rs } from '@rstest/core';
import { value } from './src/foo';
rs.mock('./src/foo', () => ({ value: 'mock_a' }));
export const result = value;
