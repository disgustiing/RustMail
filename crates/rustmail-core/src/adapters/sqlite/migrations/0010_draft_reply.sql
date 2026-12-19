-- Этап 6.6: связь черновика с исходным письмом (Reply / Reply All).
-- in_reply_to — Message-ID исходного письма; references — JSON-массив Message-ID.
ALTER TABLE drafts ADD COLUMN in_reply_to TEXT;
ALTER TABLE drafts ADD COLUMN references_header TEXT NOT NULL DEFAULT '[]';
