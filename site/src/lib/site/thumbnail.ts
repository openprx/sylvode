import { object } from "../fields/commerce";
import type { SiteClient } from "./client";
import type { SiteField, SiteRecord } from "./types";

export interface Thumbnail {
  src: string;
  alt: string;
}

export function firstThumbnail(
  client: SiteClient,
  binding: string,
  fields: SiteField[],
  row: SiteRecord,
): Thumbnail | undefined {
  for (const field of fields) {
    const images = row.values[field.key];
    for (const value of Array.isArray(images) ? images : [images]) {
      const { file_id, name } = object(value);
      if (typeof file_id === "string" && file_id) {
        return {
          src: client.file(binding, row.id, field.key, file_id),
          alt: typeof name === "string" ? name : field.label,
        };
      }
    }
  }
  return undefined;
}
