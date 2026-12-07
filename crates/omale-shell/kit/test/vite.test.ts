import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { shellIndexHtml } from "../vite.ts";

describe("shellIndexHtml", () => {
  const html = shellIndexHtml({ base: "/_web/", entry: "assets/main-abc.js", css: ["assets/main-abc.css"] });
  it("opts the document out of machine translation", () => {
    assert.match(html, /<html[^>]*\stranslate="no"/);
    assert.match(html, /<meta name="google" content="notranslate" \/>/);
  });
  it("claims no static language — the runtime sets it from the locale", () => {
    assert.doesNotMatch(html, /<html[^>]*\slang=/);
  });
  it("references the entry and its CSS under the base", () => {
    assert.match(html, /<script type="module" src="\/_web\/assets\/main-abc\.js"><\/script>/);
    assert.match(html, /<link rel="stylesheet" href="\/_web\/assets\/main-abc\.css" \/>/);
    assert.match(html, /<div id="root"><\/div>/);
  });
});
