-- A plugin migration's down script (`NNNN_name.down.sql`), kept as it was when the migration was applied, so a
-- rollback to an older version can undo it even though the older package does not ship it. NULL: irreversible.
ALTER TABLE kernel_plugin_migrations ADD COLUMN down TEXT;
