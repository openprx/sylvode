import { expect, test } from "bun:test";
import { inlineMediaKind, parseMediaFiles, safeMediaUrl } from "../src/lib/fields/media";

test("inlineMediaKind detects supported video and audio MIME types and extensions", () => {
  expect(inlineMediaKind("video/mp4", "clip.bin")).toBe("video");
  expect(inlineMediaKind("video/webm; codecs=vp9", "clip")).toBe("video");
  expect(inlineMediaKind("audio/mpeg", "voice")).toBe("audio");
  expect(inlineMediaKind("audio/wav", "voice")).toBe("audio");
  expect(inlineMediaKind("audio/ogg", "voice")).toBe("audio");
  expect(inlineMediaKind("audio/webm", "note.webm")).toBe("audio");
  expect(inlineMediaKind("audio/mp4", "note")).toBe("audio");
  expect(inlineMediaKind(undefined, "demo.mp4")).toBe("video");
  expect(inlineMediaKind("application/octet-stream", "demo.webm?token=1")).toBe("video");
  expect(inlineMediaKind(undefined, "clip.mp3")).toBe("audio");
  expect(inlineMediaKind(undefined, "clip.wav")).toBe("audio");
  expect(inlineMediaKind(undefined, "clip.ogg")).toBe("audio");
  expect(inlineMediaKind(undefined, "clip.m4a")).toBe("audio");
  expect(inlineMediaKind("application/pdf", "report.pdf")).toBeNull();
  expect(inlineMediaKind("image/png", "photo.png")).toBeNull();
});

test("safeMediaUrl allows http(s) and relative paths and blocks unsafe schemes", () => {
  expect(safeMediaUrl("https://example.com/demo.mp4")).toBe("https://example.com/demo.mp4");
  expect(safeMediaUrl("/api/v1/uploads/demo.mp3")).toBe("/api/v1/uploads/demo.mp3");
  expect(safeMediaUrl("//evil.example/a.mp4")).toBeNull();
  expect(safeMediaUrl("javascript:alert(1)")).toBeNull();
  expect(safeMediaUrl("data:video/mp4;base64,AA==")).toBeNull();
});

test("parseMediaFiles normalizes strings, objects, and arrays", () => {
  expect(
    parseMediaFiles([
      { url: "/api/v1/uploads/intro.mp4", name: "intro.mp4", content_type: "video/mp4" },
      { href: "https://cdn.example.com/podcast.m4a", file_name: "podcast.m4a" },
      "/api/v1/uploads/spec.pdf",
      { url: "javascript:alert(1)", name: "bad.mp4" },
    ]),
  ).toEqual([
    { name: "intro.mp4", url: "/api/v1/uploads/intro.mp4", mediaKind: "video" },
    { name: "podcast.m4a", url: "https://cdn.example.com/podcast.m4a", mediaKind: "audio" },
    { name: "spec.pdf", url: "/api/v1/uploads/spec.pdf", mediaKind: null },
  ]);
});
