import { describe, it, expect } from "vitest";
import { fromExtension, lyricText } from "../src/lyrics-search";

describe("extension lyrics", () => {
  it("maps candidates to selectable results without colliding with LRCLIB ids", () => {
    const results = fromExtension(
      [
        {
          providerId: "fake",
          title: "Luz",
          artist: "Ana",
          synced: "[00:01.00] hola",
          plain: "hola",
          instrumental: false,
        },
        {
          providerId: "empty",
          title: "Luz",
          artist: "Ana",
          synced: null,
          plain: null,
          instrumental: true,
        },
        {
          providerId: "text",
          title: "Luz",
          artist: "Ana",
          synced: null,
          plain: "solo texto",
          instrumental: false,
        },
      ],
      { album: "Mar", duration: 200 },
    );
    expect(results.map((r) => r.id)).toEqual([-1, -2]);
    expect(results[0]).toMatchObject({
      provider: "fake",
      albumName: "Mar",
      duration: 200,
    });
    expect(lyricText(results[0])).toBe("[00:01.00] hola");
    expect(lyricText(results[1])).toBe("solo texto");
  });
});
