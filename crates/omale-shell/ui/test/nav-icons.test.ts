import { test } from "node:test";
import assert from "node:assert/strict";
import { FALLBACK_ICON, NAV_ICONS, navIcon } from "../src/navIcons.ts";

test("a curated name draws its own icon", () => {
  assert.equal(navIcon("mail"), NAV_ICONS["mail"]);
  assert.notEqual(navIcon("mail"), NAV_ICONS[FALLBACK_ICON]);
});

test("unknown, absent and prototype names draw the fallback", () => {
  for (const name of ["no-such-icon", undefined, "constructor", "toString"]) {
    assert.equal(navIcon(name), NAV_ICONS[FALLBACK_ICON], String(name));
  }
});

test("every icon has artwork and names are kebab-case", () => {
  for (const [name, nodes] of Object.entries(NAV_ICONS)) {
    assert.match(name, /^[a-z][a-z0-9]*(-[a-z0-9]+)*$/);
    assert.ok(nodes.length > 0, name);
  }
});
