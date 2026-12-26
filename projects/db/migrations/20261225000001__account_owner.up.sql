ALTER TABLE accounts ADD COLUMN owner_user_id TEXT CHECK (owner_user_id IS NULL OR owner_user_id <> '');
