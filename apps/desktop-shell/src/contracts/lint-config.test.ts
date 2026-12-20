import { ESLint } from "eslint";
import { describe, expect, it } from "vitest";

// T02: packaging output must not pollute source lint, and source rules must stay active.
describe("Desktop lint after packaging", () => {
  const eslint = new ESLint();

  it.each([
    "release/win-unpacked/resources/studio/assets/index.js",
    "release-arm64-rc/win-arm64-unpacked/resources/studio/assets/index.js",
    "release-x64-rc/win-unpacked/resources/studio/assets/index.js",
  ])("ignores generated Electron package files: %s", async (file) => {
    expect(await eslint.isPathIgnored(file)).toBe(true);
  }, 15_000);

  it("still reports real source lint errors", async () => {
    const [result] = await eslint.lintText("const unusedProductionValue = 1;", {
      filePath: "src/lint-regression-fixture.ts",
    });
    expect(result.messages.some((message) => message.ruleId === "@typescript-eslint/no-unused-vars")).toBe(true);
    expect(await eslint.isPathIgnored("electron/main.ts")).toBe(false);
  }, 15_000);
  it("recognizes CommonJS QA tools without disabling production or undefined-variable checks",async()=>{
    const [qa]=await eslint.lintText('const fs = require("node:fs"); console.log(process.argv[0], fs.existsSync("fixture"));',{filePath:"qa/lint-qa-fixture.cjs"});
    expect(qa.errorCount).toBe(0);
    const [bad]=await eslint.lintText('nonexistentQaSymbol();',{filePath:"qa/lint-qa-fixture.cjs"});
    expect(bad.messages.some(message=>message.ruleId==="no-undef")).toBe(true);
    const [browser]=await eslint.lintText('const page = require("fixture"); page.evaluate(() => window.location.href + document.title);',{filePath:"qa/lint-qa.browser.cjs"});
    expect(browser.errorCount).toBe(0);
  });
  it("keeps native approval source lint-clean while all security rules stay enabled",async()=>{
    const results=await eslint.lintFiles(["electron/native-action-review.ts"]);
    expect(results.reduce((sum,result)=>sum+result.errorCount,0)).toBe(0);
  });
});
