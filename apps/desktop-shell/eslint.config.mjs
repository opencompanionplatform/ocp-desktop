import js from "@eslint/js";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist-electron/**", "dist-renderer/**", "release/**", "release-*/win*-unpacked/**", "node_modules/**"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["**/*.ts", "**/*.tsx"],
    rules: {
      "@typescript-eslint/consistent-type-imports": "error",
      "@typescript-eslint/no-unused-vars": ["error", { "argsIgnorePattern": "^_" }]
    }
  },
  {
    // Node ESM test fixtures use the built-in WHATWG URL global.
    files: ["test/*.mjs"],
    languageOptions: { globals: { URL: "readonly" } }
  },
  {
    // Executable Node QA fixtures are intentionally CommonJS, not production TS.
    files: ["qa*.cjs", "qa/*.cjs"],
    languageOptions: { sourceType: "commonjs", globals: { require: "readonly", module: "readonly", exports: "readonly", __dirname: "readonly", process: "readonly", console: "readonly", Buffer: "readonly" } },
    rules: { "@typescript-eslint/no-require-imports": "off" }
  },
  {
    // These files use page.evaluate() with browser-side callback code.
    files: ["qa/*.browser.cjs"],
    languageOptions: { globals: { window: "readonly", document: "readonly" } }
  }
);
