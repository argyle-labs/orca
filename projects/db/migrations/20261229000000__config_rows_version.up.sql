ALTER TABLE config_rows ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE config_rows ADD COLUMN origin TEXT NOT NULL DEFAULT '';
UPDATE config_rows
   SET version = COALESCE(
           CAST(strftime('%s', updated_at) AS INTEGER) * 1000
           + CAST(substr(strftime('%f', updated_at), -3) AS INTEGER),
           0
       ) << 16,
       origin  = host_owner;
