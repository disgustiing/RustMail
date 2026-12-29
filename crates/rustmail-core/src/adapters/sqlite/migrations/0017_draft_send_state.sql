-- Existing drafts remain editable. A confirmed SMTP send is tracked separately
-- from server-side Drafts cleanup so a failed cleanup never loses identity.
ALTER TABLE drafts ADD COLUMN send_state TEXT NOT NULL DEFAULT 'active'
    CHECK (send_state IN ('active', 'syncing', 'deleting', 'sending', 'indeterminate', 'sent_pending_cleanup'));

CREATE INDEX ix_drafts_send_state ON drafts(account_id, send_state);
