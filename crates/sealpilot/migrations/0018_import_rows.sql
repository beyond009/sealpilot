-- Rows that came from a file import (`import.csv`) carry the import's id, so undoing that import deletes
-- exactly them. Additive: synced rows keep NULL. Accounts made for imported history use account_kind 'manual'.
ALTER TABLE fills ADD COLUMN import_id INTEGER;
ALTER TABLE income ADD COLUMN import_id INTEGER;
CREATE INDEX fills_import ON fills (account_id, import_id) WHERE import_id IS NOT NULL;
CREATE INDEX income_import ON income (account_id, import_id) WHERE import_id IS NOT NULL;
