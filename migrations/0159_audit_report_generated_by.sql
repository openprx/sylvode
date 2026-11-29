-- generated_by stored the creating user. User ids are 36-character UUIDs and the column
-- was varchar(30), so every insert failed with a data exception and the route answered
-- "database error" without writing a row. text holds the id. Safe to run again.

DO $$
BEGIN
  IF EXISTS (
    SELECT 1
    FROM information_schema.columns
    WHERE table_schema = current_schema()
      AND table_name = 'decision_audit_reports'
      AND column_name = 'generated_by'
      AND udt_name <> 'text'
  ) THEN
    ALTER TABLE decision_audit_reports
      ALTER COLUMN generated_by TYPE text;
  END IF;
END $$;
