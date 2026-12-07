// Lint is about structure (size, nesting, branching, arity), not style:
// formatting is left alone on purpose.
import js from "@eslint/js";
import tseslint from "typescript-eslint";
import sonarjs from "eslint-plugin-sonarjs";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";

export default tseslint.config(
  {
    ignores: ["**/node_modules/**", "**/dist/**", "target/**", "**/*.d.ts"],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    languageOptions: {
      ecmaVersion: "latest",
      sourceType: "module",
      globals: { ...globals.browser, ...globals.node },
      parserOptions: { ecmaFeatures: { jsx: true } },
    },
    plugins: { sonarjs },
    rules: {
      "sonarjs/cognitive-complexity": ["error", 15],
      complexity: ["error", 10],
      "max-params": ["error", 4],
      "max-lines-per-function": ["error", { max: 80, skipBlankLines: true, skipComments: true }],
      "max-lines": ["error", { max: 400, skipBlankLines: true, skipComments: true }],
      "max-depth": ["error", 4],
      "max-nested-callbacks": ["error", 3],
    },
  },
  {
    files: ["crates/omale-shell/kit/**/*.{ts,tsx}", "crates/omale-shell/ui/**/*.{ts,tsx}", "crates/omale-debug/ui/**/*.{js,jsx}", "examples/basic/ui/**/*.{ts,tsx}"],
    ...reactHooks.configs.flat.recommended,
  },
  {
    files: ["**/*.cjs"],
    languageOptions: { sourceType: "commonjs" },
    rules: { "@typescript-eslint/no-require-imports": "off" },
  },
  {
    files: ["**/test/**", "**/*.test.*"],
    rules: {
      "max-lines-per-function": "off",
      "max-nested-callbacks": ["error", 4],
      "max-lines": ["error", { max: 600, skipBlankLines: true, skipComments: true }],
    },
  },
);
