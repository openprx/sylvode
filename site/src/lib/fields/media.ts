import { object } from "./commerce";

export interface MediaFileItem {
  name: string;
  url: string;
  mediaKind: "video" | "audio" | null;
}

const VIDEO_EXTENSION = /\.(mp4|webm)(?:[?#].*)?$/i;
const AUDIO_EXTENSION = /\.(mp3|wav|ogg|m4a)(?:[?#].*)?$/i;
const INLINE_VIDEO_MIME = new Set(["video/mp4", "video/webm"]);
const INLINE_AUDIO_MIME = new Set([
  "audio/mpeg",
  "audio/wav",
  "audio/ogg",
  "audio/webm",
  "audio/mp4",
]);

/** Allow only http(s) and same-origin relative paths for media/download URLs. */
export function safeMediaUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith("/") && !trimmed.startsWith("//")) return trimmed;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? trimmed : null;
  } catch {
    return null;
  }
}

/** Detects browser-playable video or audio files by MIME type or filename extension. */
export function inlineMediaKind(
  contentType: string | undefined,
  nameOrUrl: string,
): "video" | "audio" | null {
  const mime = contentType?.split(";")[0]?.trim().toLowerCase();
  if (mime) {
    if (INLINE_VIDEO_MIME.has(mime)) return "video";
    if (INLINE_AUDIO_MIME.has(mime)) return "audio";
    if (mime !== "application/octet-stream") return null;
  }
  if (VIDEO_EXTENSION.test(nameOrUrl)) return "video";
  if (AUDIO_EXTENSION.test(nameOrUrl)) return "audio";
  return null;
}

function fileNameFromUrl(url: string): string {
  try {
    const path = new URL(url, "https://sylvode.invalid/").pathname;
    const last = decodeURIComponent(path.split("/").filter(Boolean).pop() ?? "");
    return last || url;
  } catch {
    return url;
  }
}

/** Normalizes a file/attachment field value into safe downloadable/playable items. */
export function parseMediaFiles(value: unknown): MediaFileItem[] {
  const rawList = Array.isArray(value) ? value : value ? [value] : [];
  const items: MediaFileItem[] = [];
  for (const entry of rawList) {
    let rawUrl = "";
    let name = "";
    let contentType: string | undefined;
    if (typeof entry === "string") {
      rawUrl = entry;
    } else {
      const obj = object(entry);
      for (const key of ["url", "href", "src"]) {
        if (typeof obj[key] === "string" && obj[key].trim()) {
          rawUrl = obj[key];
          break;
        }
      }
      if (typeof obj.name === "string" && obj.name.trim()) name = obj.name.trim();
      else if (typeof obj.file_name === "string" && obj.file_name.trim())
        name = obj.file_name.trim();
      if (typeof obj.content_type === "string") contentType = obj.content_type;
      else if (typeof obj.mime_type === "string") contentType = obj.mime_type;
    }
    const url = safeMediaUrl(rawUrl);
    if (!url) continue;
    const displayName = name || fileNameFromUrl(url);
    items.push({
      name: displayName,
      url,
      mediaKind: inlineMediaKind(contentType, displayName || url),
    });
  }
  return items;
}
