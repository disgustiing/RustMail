-- Keep the identity of an IMAP APPEND attempt independently of its result.
-- Old drafts have no operation marker and cannot be recovered by a header search.
ALTER TABLE drafts ADD COLUMN content_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN copy_operation_id TEXT;
ALTER TABLE drafts ADD COLUMN copy_fingerprint TEXT;
ALTER TABLE drafts ADD COLUMN pending_operation_id TEXT;
ALTER TABLE drafts ADD COLUMN pending_fingerprint TEXT;
ALTER TABLE drafts ADD COLUMN append_phase TEXT NOT NULL DEFAULT 'none';
ALTER TABLE drafts ADD COLUMN recovery_required INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN recovery_checked INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN delete_confirmed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN delete_attempting INTEGER NOT NULL DEFAULT 0;
