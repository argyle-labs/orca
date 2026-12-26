import js from '@eslint/js';
import comments from '@eslint-community/eslint-plugin-eslint-comments/configs';
import svelte from 'eslint-plugin-svelte';
import globals from 'globals';
import tseslint from 'typescript-eslint';
export function argyleConfig({ tsconfigRootDir, ignores = [] }) {
    return [
        {
            ignores: [
                '**/node_modules/**',
                '**/dist/**',
                '**/.svelte-kit/**',
                '**/coverage/**',
                '**/*.gen.ts',
                ...ignores,
            ],
        },
        js.configs.recommended,
        ...tseslint.configs.strictTypeChecked,
        ...tseslint.configs.stylisticTypeChecked,
        ...svelte.configs['flat/recommended'],
        comments.recommended,
        {
            languageOptions: {
                globals: { ...globals.browser, ...globals.node },
                parserOptions: {
                    projectService: true,
                    tsconfigRootDir,
                    extraFileExtensions: ['.svelte'],
                },
            },
        },
        {
            files: ['**/*.svelte', '**/*.svelte.ts', '**/*.svelte.js'],
            languageOptions: { parserOptions: { parser: tseslint.parser } },
        },
        {
            rules: {
                '@typescript-eslint/no-unused-vars': ['error', { ignoreRestSiblings: true }],
                '@typescript-eslint/restrict-template-expressions': [
                    'error',
                    {
                        allowAny: false,
                        allowBoolean: false,
                        allowNever: false,
                        allowNullish: false,
                        allowNumber: true,
                        allowRegExp: false,
                    },
                ],
                '@eslint-community/eslint-comments/require-description': 'error',
                '@eslint-community/eslint-comments/no-unused-disable': 'error',
            },
        },
    ];
}
