-- Only newly published images have measured dimensions. Older objects stay unmeasured.
ALTER TABLE upload_objects
    ADD COLUMN image_width bigint,
    ADD COLUMN image_height bigint,
    ADD CONSTRAINT upload_image_dimensions CHECK (
        (image_width IS NULL AND image_height IS NULL) OR
        (image_width IS NOT NULL AND image_height IS NOT NULL AND
         image_width BETWEEN 1 AND 4294967295 AND image_height BETWEEN 1 AND 4294967295)
    );
