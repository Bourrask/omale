import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { applyDocumentLang } from "../src/config.ts";

describe("applyDocumentLang", () => {
  it("sets <html lang> to the shell locale", () => {
    const doc = { documentElement: { lang: "" } };
    applyDocumentLang("fr-FR", doc);
    assert.equal(doc.documentElement.lang, "fr-FR");
    applyDocumentLang("en", doc);
    assert.equal(doc.documentElement.lang, "en");
  });
  it("leaves the attribute alone on an empty locale", () => {
    const doc = { documentElement: { lang: "de" } };
    applyDocumentLang("", doc);
    assert.equal(doc.documentElement.lang, "de");
  });
});
