// Local change: the island's look (src/core/look.ts) and the per-pill outfits.
import { test } from "node:test";
import assert from "node:assert/strict";
import { islandLook, islandOpacity, islandTheme, luminance, parseHex } from "../src/core/look.ts";
import { pillOutfit, OUTFIT_SELECTIONS } from "../src/mochi/wardrobe.ts";
import { brand } from "../src/i18n/i18n.ts";

test("the app and its mascot are called Hoot on screen, the wake word keeps its name", () => {
  assert.equal(brand("Open Coucou"), "Open Hoot");
  assert.equal(brand("Mochi's sounds"), "Hoot's sounds");
  assert.equal(brand("Coucou'yu geri getirmek"), "Hoot'u geri getirmek");
  assert.equal(brand("Mochi'nin sesleri, Coucou'nun ayarı"), "Hoot'un sesleri, Hoot'un ayarı");
  assert.equal(brand("Coucou'ya git, Mochi'de dur"), "Hoot'a git, Hoot'ta dur");
  assert.equal(brand("Say OK Coucou"), "Say OK Coucou");
  assert.equal(brand("github.com/x/coucou"), "github.com/x/coucou");
});

test("the island is black at full opacity unless it follows the accent colour", () => {
  assert.equal(islandLook({}, "#FFFFFF").background, "rgba(0, 0, 0, 1)");
  assert.equal(islandLook({ islandBackground: "accent" }, "#336699").background, "rgba(51, 102, 153, 1)");
  // No accent known yet: black, not garbage.
  assert.equal(islandLook({ islandBackground: "accent" }, null).background, "rgba(0, 0, 0, 1)");
});

test("the opacity snaps to 0, 33, 66 or 100 %", () => {
  assert.equal(islandOpacity({}), 100);
  assert.equal(islandOpacity({ islandOpacity: 30 }), 33);
  assert.equal(islandOpacity({ islandOpacity: 0 }), 0);
  assert.equal(islandOpacity({ islandOpacity: Number.NaN }), 100);
  assert.equal(islandLook({ islandOpacity: 66 }, null).background, "rgba(0, 0, 0, 0.66)");
});

test("text turns dark only on a light colour that covers the island", () => {
  assert.equal(islandLook({ islandBackground: "accent" }, "#F5D76E").light, true);
  assert.equal(islandLook({ islandBackground: "accent" }, "#1E3A8A").light, false);
  assert.equal(islandLook({ islandBackground: "accent", islandOpacity: 33 }, "#F5D76E").light, false);
  assert.ok(luminance([255, 255, 255]) > 0.99 && luminance([0, 0, 0]) === 0);
  assert.equal(parseHex("#12345"), null);
});

test("with the accent colour the cards take dark shades of it", () => {
  assert.equal(islandLook({}, "#FFFFFF").surfaces, null);
  const s = islandLook({ islandBackground: "accent" }, "#FFFFFF").surfaces;
  assert.equal(s["--card"], "rgb(51, 51, 51)");
  // Dark enough for white text whatever the accent.
  assert.ok(luminance([51, 51, 51]) < 0.05);
  assert.equal(islandLook({ islandBackground: "accent" }, "#8B54B9").surfaces["--tab-on"], "rgb(44, 27, 59)");
});

test("acrylic is tinted with the island's colour", () => {
  const look = islandLook({ islandBackground: "accent", islandAcrylic: true }, "#0a7Bff");
  assert.equal(look.acrylic, true);
  assert.equal(look.tint, "#0a7bff");
});

test("each pill's Mochi has its own outfit; the main one keeps mochiOutfit", () => {
  const s = { mochiOutfit: "witchHat", pillOutfits: { github: "owl" } };
  assert.equal(pillOutfit(s, "main", "main"), "witchHat");
  assert.equal(pillOutfit(s, "github", "main"), "owl");
  assert.equal(pillOutfit(s, "other", "main"), "none");
  assert.equal(pillOutfit({ mochiOutfit: "x" }, "main", "main"), "auto");
  for (const animal of ["owl", "cat", "fox", "panda", "bear"]) assert.ok(OUTFIT_SELECTIONS.includes(animal));
});

test("cartoon theme uses ivory day on dark accents and anthracite night on bright accents", () => {
  const day = islandLook({ islandTheme: "cartoon", islandBackground: "accent", islandAcrylic: true }, "#123456");
  assert.equal(day.theme, "cartoon");
  assert.equal(day.cartoonTone, "light");
  assert.equal(day.background, "#FFFDF2");
  assert.equal(day.light, true);
  assert.equal(day.acrylic, false);
  assert.equal(day.tint, "#FFFDF2");
  assert.equal(day.surfaces, null);

  const dayUnset = islandLook({ islandTheme: "cartoon" }, null);
  assert.equal(dayUnset.cartoonTone, "light");
  assert.equal(dayUnset.background, "#FFFDF2");
  assert.equal(dayUnset.light, true);

  for (const bright of ["#F5D76E", "#FFFFFF", "#BAE6FD"]) {
    const night = islandLook({ islandTheme: "cartoon", islandAcrylic: true }, bright);
    assert.equal(night.theme, "cartoon");
    assert.equal(night.cartoonTone, "dark");
    assert.equal(night.background, "#23252D");
    assert.equal(night.light, false);
    assert.equal(night.acrylic, false);
    assert.equal(night.tint, "#23252D");
    assert.equal(night.surfaces, null);
  }

  assert.equal(islandLook({}, "#FFFFFF").cartoonTone, null);
  assert.equal(islandTheme({}), "classic");
  assert.equal(islandTheme({ islandTheme: "cartoon" }), "cartoon");
});
