import { describe, expect, it } from "vitest";
import {
  bestLyric,
  doubtfulLyrics,
  isTimed,
  readPick,
  sameWords,
} from "../src/lyrics-match";
import { lyricText, type LyricResult } from "../src/lyrics-search";
const song = { title: "Tema Inventado V5", artist: "Grupo Uno", duration: 200 };
const timed = "[00:01.00] primera linea\n[00:05.00] segunda linea";
const result = (value: Partial<LyricResult>): LyricResult => ({
  id: 1,
  trackName: "Tema Inventado",
  artistName: "Grupo Uno",
  albumName: "",
  duration: 200,
  plainLyrics: "primera linea\nsegunda linea",
  ...value,
});
describe("choosing lyrics", () => {
  it("prefers timed lyrics over an equally good plain result", () => {
    const best = bestLyric(
      [
        result({ id: 1 }),
        result({ id: 2, duration: 201, syncedLyrics: timed }),
      ],
      song,
    );
    expect(best?.id).toBe(2);
    expect(isTimed(lyricText(best!))).toBe(true);
  });
  it("accepts guests and accents but not another length, live version or artist", () => {
    expect(
      bestLyric([result({ artistName: "Grupo Uno, Ana" })], song),
    ).toBeTruthy();
    expect(bestLyric([result({ duration: 210 })], song)).toBeUndefined();
    expect(
      bestLyric([result({ trackName: "Tema Inventado (En Vivo)" })], song),
    ).toBeUndefined();
    expect(bestLyric([result({ artistName: "Otro" })], song)).toBeUndefined();
  });
  it("only asks about results with the same length and never trusts a bad answer", () => {
    const list = doubtfulLyrics(
      [
        result({ id: 3, trackName: "Tema" }),
        result({ id: 4, trackName: "Tema", duration: 90 }),
      ],
      song,
    );
    expect(list.map((r) => r.id)).toEqual([3]);
    expect(readPick('{"choice":1}', list)?.id).toBe(3);
    for (const answer of ['{"choice":0}', '{"choice":9}', "no sé"])
      expect(readPick(answer, list)).toBeUndefined();
  });
  it("adds times to saved plain lyrics only when the words are the same", () => {
    expect(sameWords("Primera línea\nSegunda línea", timed)).toBe(true);
    expect(sameWords("Otra letra completamente distinta", timed)).toBe(false);
  });
  it("reads timestamps written with commas or hours", () => {
    const text = lyricText(
      result({ syncedLyrics: "[00:01,50] uno\n[00:00:05.20] dos" }),
    );
    expect(text).toBe("[00:01.50] uno\n[00:05.20] dos");
    expect(isTimed(text)).toBe(true);
  });
});
