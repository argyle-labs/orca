import type { Linter } from 'eslint';

export interface ArgyleConfigOptions {
  tsconfigRootDir: string;
  ignores?: string[];
}

export function argyleConfig(options: ArgyleConfigOptions): Linter.Config[];
