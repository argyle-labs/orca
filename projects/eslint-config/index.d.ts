import type { Linter } from 'eslint';
export interface ArgyleConfigOptions {
    tsconfigRootDir: string;
    ignores?: string[];
}
export declare function argyleConfig({ tsconfigRootDir, ignores }: ArgyleConfigOptions): Linter.Config[];
