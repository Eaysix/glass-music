import { describe, expect, it } from "vitest";
import { readAnswer, suggest, swap } from "../src/organize";
import type { Track } from "../src/types";
const track = (title: string, artist = "Artista desconocido"): Track => ({
  id: title,
  path: title,
  title,
  artist,
  album: "Sin álbum",
  feats: "",
  duration: 200,
  format: "MP3",
  sampleRate: null,
  bitDepth: null,
  cover: null,
  favorite: false,
});
describe("organizing file names", () => {
  it("finds the artist that repeats across real names", () => {
    const result = suggest(
      [
        "La Santa Muerte El Alex - El Makabelico",
        "El Patron Del Mal V1- El Makabelico",
        "Ella Se Va Conmigo - El Makabelico",
        "El Wero Scarface V23 - El Makabelico",
        "El Franky V5 - El Makabelico",
      ].map((name) => track(name)),
    );
    expect(result.map((r) => r.artist)).toEqual(Array(5).fill("El Makabelico"));
    expect(result.map((r) => r.title)).toEqual([
      "La Santa Muerte El Alex",
      "El Patron Del Mal V1",
      "Ella Se Va Conmigo",
      "El Wero Scarface V23",
      "El Franky V5",
    ]);
    expect(result.every((r) => r.sure)).toBe(true);
  });
  it("recognizes the artist at the start and ignores accents and noise", () => {
    const [item] = suggest([
      track("Otra", "Canción Real"),
      track("Cancion Real - Tema (Official Video) [320kbps] ft. Ana"),
    ]);
    expect(item).toMatchObject({
      artist: "Cancion Real",
      title: "Tema",
      feats: "Ana",
      sure: true,
    });
  });
  it("leaves doubtful names unconfirmed and tagged or hyphenated songs alone", () => {
    const result = suggest([
      track("Uno - Dos"),
      track("Jay-Z"),
      track("A - B", "Alguien"),
    ]);
    expect(result).toHaveLength(1);
    expect(result[0].sure).toBe(false);
    expect(swap(result[0])).toMatchObject({ title: "Dos", artist: "Uno" });
  });
  it("rejects invented or malformed model answers", () => {
    const batch = suggest([track("Uno - Dos")]);
    const reply = (title: string, artist: string) =>
      "```json\n" +
      JSON.stringify({ songs: [{ n: 1, title, artist, feats: "" }] }) +
      "\n```";
    expect(readAnswer(reply("Dos", "Uno"), batch)[0]).toMatchObject({
      title: "Dos",
      artist: "Uno",
      sure: true,
    });
    expect(readAnswer(reply("Dos", "Inventado"), batch)).toEqual(batch);
    expect(readAnswer("no sé", batch)).toEqual(batch);
    expect(readAnswer("{roto}", batch)).toEqual(batch);
  });
});
